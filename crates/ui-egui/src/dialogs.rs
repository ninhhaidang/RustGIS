//! Dialogs (Select By Attributes, Go To XY, bookmarks, fields, definition query, rename) and
//! native file pickers.

use egui::{Align2, vec2};
use rustgis_engine::Session;
use rustgis_engine::cmd::service_added::Removal;
use rustgis_engine::data::GeometryType;
use rustgis_engine::project::Table;
use rustgis_engine::render::rustgis_tiles::{address::Reach, cache};
use serde_json::{Value, json};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use crate::theme::{Tokens, semibold};
use crate::{RustGisApp, i18n};

/// A live map by what it is (`Map::instance_id`, whatever its place among the project's maps, so
/// moving it is not another map) and its name, which a rename changes.
pub(crate) type MapKey = (u64, String);

/// The map in view, as a dialog, an import or a form remembers it to find it again.
pub(crate) fn map_key(s: &Session) -> MapKey {
    let map = s.map();
    (map.instance_id(), map.name.clone())
}

/// The project (`Session::opened`) and the map in view a dialog or a form was opened on: layer ids
/// are a map's own, so what it captured is only good while both are still in view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapOwner {
    project: u64,
    map: MapKey,
}

impl MapOwner {
    pub(crate) fn of(s: &Session) -> Self {
        Self { project: s.opened, map: map_key(s) }
    }

    /// Whether `s` still has the project open it was made in.
    pub(crate) fn in_project(&self, s: &Session) -> bool {
        self.project == s.opened
    }

    /// Whether `s` still has that project open with that map in view (a moved map is the same one).
    pub(crate) fn holds(&self, s: &Session) -> bool {
        self.in_view(s) && self.map.1 == s.map().name
    }

    /// Whether `s` still has that project open with that map in view, renamed or not.
    pub(crate) fn in_view(&self, s: &Session) -> bool {
        self.in_project(s) && self.map.0 == s.map().instance_id()
    }
}

#[derive(Default)]
pub struct Dialogs {
    /// How many times a dialog has been opened through [`Dialogs::open`], so a window serving one dialog can tell it from the
    /// next one that opens under the same name (the drawings of a drop, one after the other).
    pub(crate) opened: u64,
    pub(crate) extract: Option<crate::extracttiles::Form>,
    pub(crate) point_read: Option<PointRead>,
    pub(crate) point_focus: bool,
    /// Project Properties: the system text last read, and what was said of it (and whether that is
    /// an error); empty when the dialog opens, so each opening reads its text once.
    pub project_crs_said: Option<(String, Option<(String, bool)>)>,
    /// The layer captured when Define Projection opens; changing selection must not retarget it.
    pub projection_layer: Option<u32>,
    /// Map-local layer IDs require the dialog to retain its original project and map as well.
    pub projection_map: Option<MapOwner>,
    /// The layer Add Field, Calculate Field, Select By Attributes and Rename Layer act on (its id
    /// and live instance), captured when they open, and in Select By Attributes also when another
    /// is picked ([`Self::hold_layer`]): changing what Layers selects must not retarget them.
    pub field_layer: Option<(u32, u64)>,
    /// The map `field_layer`, or the group a Rename dialog renames, lives in: its ids are only good
    /// while that map is in view.
    pub field_map: Option<MapOwner>,
    /// The map or layout Rename Map or Rename Layout was opened on, by its live instance id, which
    /// another project's "Map" or "Layout" doesn't have.
    pub(crate) renamed_instance: Option<u64>,
    /// The map's group identities as Rename Group or Rename Service Group opened.
    pub(crate) opened_groups: std::collections::BTreeMap<u32, u64>,
    pub geometry: Option<crate::geometrycalc::Form>,
    /// Layout Wizard: what it has asked so far (#2850).
    pub publication: Option<crate::publicationwizard::Draft>,
    pub repair: Option<crate::repairsource::Form>,
    pub conflicts: Option<crate::conflictsui::Form>,
    #[cfg(not(target_arch = "wasm32"))]
    pub reload: Option<crate::reloaddata::Form>,
    pub open: Option<&'static str>,
    /// The open dialog was asked for again: it comes to the front.
    pub(crate) forward: bool,
    /// Frames until the open dialog is raised over a feature pop-up that appeared beside it: egui
    /// keeps a new area on top through the frame it appears in (#5850).
    pub(crate) raise_in: u8,
    pub layer: String,
    /// The standalone table Add Field and Calculate Field act on, when opened from its view: the
    /// project it is in ([`Session::opened`]) and its id, which another project may give again;
    /// None for the active layer.
    pub table: Option<(u64, u32)>,
    /// The live instance captured with `table`, so a replacement table with the same id resets the
    /// dialog instead of retaining a stale draft.
    pub(crate) table_instance: Option<u64>,
    /// PostGIS and GeoPackage save/discard targets use IDs because display names can repeat.
    pub source_layer: Option<u32>,
    /// The live instance captured with the map-local ID; Undo can make that ID reusable.
    pub source_instance: Option<u64>,
    /// Layer IDs are map-local; source writes must stay in the captured project and map.
    pub source_map: Option<MapOwner>,
    /// The source-backed layer last counted, by numeric ID.
    pub counted: String,
    /// Revision after the last count command, which itself advances the session revision.
    pub counted_revision: Option<u64>,
    pub counted_instance: Option<u64>,
    pub text: String,
    pub a: String,
    pub b: String,
    pub c: String,
    /// Add Data From URL: the area of a vector file to read, as typed (empty for the whole file).
    pub area: String,
    /// Go To XY: the system its X and Y are in: empty for degrees, `map` for the map's own, or a
    /// layer's name for the system it was read in.
    pub xy_system: String,
    /// Go To XY: the system `xy_system` named when its X and Y were filled ([`xy_key`]): the
    /// map's projection, or a layer's, changing under the same entry makes them numbers in another
    /// system.
    pub xy_named: String,
    pub d: String,
    pub e: String,
    /// Escape asked for the open dialog to close (`chrome::shortcuts`).
    pub(crate) cancel: Option<&'static str>,
    /// Add From Database: load the PostgreSQL table whole, to be edited and saved back.
    pub edit: bool,
    pub mode: &'static str,
    /// Add Tile Layer: a Protomaps basemap palette, empty for automatic styling.
    pub(crate) tile_flavour: &'static str,
    /// The box a dialog opens in ([`focus_dialog_box`]), which a refused name gives the focus back.
    pub(crate) dialog_box: Option<egui::Id>,
    /// That box is still to take the focus: the dialog just opened, or what it holds was refused.
    pub(crate) ask_focus: bool,
    /// Export Features' GeoPackage destination: one of [`GPKG_MODES`]' codes (empty: a new file).
    pub gpkg_mode: &'static str,
    /// Export Features to PostGIS ([`POSTGIS`]) replaces a table that is there. The connection typed
    /// is in `a`, its password in `b`, the schema in `c` and the table in `d`.
    pub pg_replace: bool,
    /// Export Features' GeoParquet version: one of [`GEOPARQUET_VERSIONS`]' codes (empty: 1.1).
    pub geoparquet: &'static str,
    /// Export Features' choice to reorder a GeoParquet's rows by location (`None`: the version's
    /// default, on for 2.0).
    pub spatial_order: Option<bool>,
    /// Export Features writes the selected features alone.
    pub selected_only: bool,
    /// Export Orbit's file picker is open: the button stays disabled until it answers.
    pub orbit_picking: bool,
    /// The request id owning `orbit_picking`, so a stale answer cannot clear a newer picker.
    #[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "the browser has no system file picker"))]
    pub(crate) orbit_request: Option<u64>,
    /// Export Features' or Export Table's file picker is open: the button waits for it.
    pub export_picking: bool,
    /// The request id owning `export_picking`, so a stale answer cannot clear a newer picker.
    pub(crate) export_request: Option<u64>,
    /// The layer Export Features was opened on (its id and instance), exported whatever is
    /// selected while the dialog stays open.
    pub export_layer: Option<(u32, u64)>,
    /// The standalone table picked in Export Table (its id and instance), refused once those
    /// contents are gone: ids are reused by other projects.
    pub export_table: Option<(u32, u64)>,
    pub flag: bool,
    pub error: Option<String>,
    pub info: Option<String>,
    /// The saved connection this dialog was opened on, by id (see `connectionui::picked`).
    pub connection: Option<String>,
    pub(crate) move_token: crate::move_token::Choice,
    pub(crate) url_retry: Option<crate::move_token::Retry>,
    /// Choices found for the dialog (database or GeoPackage tables; delimited text columns).
    pub list: Vec<String>,
    /// The database or GeoPackage file whose tables were last listed.
    pub listed: Option<String>,
    /// The package whose tables are being listed off the frame (#4650), and where its own answer
    /// lands: a newer listing replaces it, so an older one's answer is never taken for it.
    #[cfg(not(target_arch = "wasm32"))]
    pub listing: Option<(String, crate::Slot<crate::Landed>)>,
    /// Add Delimited Text's file, picked before the dialog opens.
    pub csv: Option<CsvFile>,
    /// Explicit column selections survive coordinate-system changes, including a pick of None.
    pub csv_picked: bool,
    /// Coordinate-system edits are applied on focus loss, rather than parsed while typing.
    pub csv_crs_dirty: bool,
    /// Import DXF's file, picked before the dialog opens.
    pub dxf: Option<DxfFile>,
    /// Select By Attributes' Values list: its field, and the values read for it.
    pub values: crate::fieldvalues::Form,
    /// Select By Attributes' count of the rows its clause matches: counted once per clause and
    /// set of rows, off the frame (#2946).
    pub matching: crate::matchcount::Count,
    /// Calculate Field's expression as last read, kept while its text and layer are the same.
    pub calculation: crate::calcread::Reading,
    /// Reset collapsed then closed dialogs when reopening
    pub reset_collapse: bool,
}

/// A file picked for Add Delimited Text.
#[derive(Clone)]
pub struct CsvFile {
    pub name: String,
    pub source: CsvSource,
}

/// Where a file picked for Add Delimited Text is: on disk, or (in the browser) its bytes, kept
/// until it is added.
#[derive(Clone)]
pub enum CsvSource {
    Path(String),
    Bytes(Vec<u8>),
}

/// Saved Add Delimited Text dialog inputs carried across a desktop background `readjob` so a
/// failed read restores the file, explicit column picks, coordinate system, and separator.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
pub(crate) struct CsvRetry {
    opened: u64,
    file: CsvFile,
    a: String,
    b: String,
    c: String,
    text: String,
    mode: &'static str,
    list: Vec<String>,
    csv_picked: bool,
}

/// Handles completion of a desktop Add Delimited Text `readjob`: remembers a valid CRS on success,
/// and restores the dialog with its file, picks, and error on failure (never on Cancel or after a
/// project switch, and never overwriting a newer dialog).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn csv_add_landed(app: &mut RustGisApp, retry: CsvRetry, result: crate::Landed) {
    match result {
        crate::Landed::Ran(Ok(_)) => {
            app.remember_crs_if_listed(retry.text.trim());
        }
        crate::Landed::Ran(Err(e)) => {
            // Command failures are already recorded as session notices by `run_with_prepared_inner`
            // (`command_failed`), so declining to overwrite another open dialog never drops the error silently.
            if app.dialogs.open.is_none() {
                app.dialogs.replace_with(Dialogs {
                    open: Some("addCsv"),
                    csv: Some(retry.file),
                    a: retry.a,
                    b: retry.b,
                    c: retry.c,
                    text: retry.text,
                    mode: retry.mode,
                    list: retry.list,
                    csv_picked: retry.csv_picked,
                    csv_crs_dirty: false,
                    error: Some(e),
                    reset_collapse: true,
                    ..Dialogs::default()
                });
            } else if app.dialogs.open == Some("addCsv") && app.dialogs.opened == retry.opened {
                app.dialogs.csv = Some(retry.file);
                app.dialogs.a = retry.a;
                app.dialogs.b = retry.b;
                app.dialogs.c = retry.c;
                app.dialogs.text = retry.text;
                app.dialogs.mode = retry.mode;
                app.dialogs.list = retry.list;
                app.dialogs.csv_picked = retry.csv_picked;
                app.dialogs.csv_crs_dirty = false;
                app.dialogs.error = Some(e);
            }
        }
        crate::Landed::NotRun(_) => {}
    }
}

/// A drawing picked for Import DXF.
pub struct DxfFile {
    group: Option<crate::layerchooser::DropGroup>,
    pub name: String,
    pub source: DxfSource,
}

/// Where a drawing picked for Import DXF is: on disk, or (in the browser) its bytes, kept until it
/// is added.
pub enum DxfSource {
    Path(String),
    Bytes(Vec<u8>),
}

impl Dialogs {
    /// Replaces the whole dialog state with `next`, advancing the opening generation from this
    /// one so a picker answering for the old dialog cannot match the replacement.
    pub(crate) fn replace_with(&mut self, mut next: Self) {
        next.opened = self.opened.wrapping_add(1);
        *self = next;
    }

    /// Add Field or Calculate Field asked for again where it is already open, on the same
    /// standalone table (`table`) or layer: it comes to the front with what was typed (#5572).
    /// `false` when it has to be opened.
    pub(crate) fn asked_again(&mut self, which: &str, s: &Session, table: Option<u32>, layer: Option<u32>) -> bool {
        let same_target = match (table, layer) {
            (Some(id), _) => {
                self.table == Some((s.opened, id)) && s.project.table(id).is_some_and(|t| self.table_instance == Some(t.instance_id()))
            }
            (None, Some(id)) => s.map().layer(id).is_some_and(|l| {
                self.field_layer == Some((id, l.instance_id())) && self.field_map.as_ref().is_some_and(|owner| owner.holds(s))
            }),
            (None, None) => false,
        };
        let again = matches!(which, "addField" | "calculateField") && self.open == Some(which) && same_target;
        self.forward |= again;
        again
    }

    /// Opens Add Field, Calculate Field or Export Table (`which`) on standalone table `id`.
    pub fn open_on_table(&mut self, which: &str, s: &Session, id: u32) -> Result<(), String> {
        // The name kept is a `&'static str`, as `open` keeps it.
        let name: &'static str = match which {
            "addField" => "addField",
            "calculateField" => "calculateField",
            "exportTable" => "exportTable",
            other => return Err(format!("dialog '{other}' doesn't open on a table")),
        };
        let table = s.project.table(id).ok_or("no such table")?;
        let opened = self.opened + 1;
        let table_instance = Some(table.instance_id());
        *self = Dialogs {
            open: Some(name),
            mode: "new",
            ask_focus: true,
            reset_collapse: true,
            table: Some((s.opened, id)),
            table_instance,
            opened,
            ..Dialogs::default()
        };
        match name {
            "addField" => self.b = "Double".into(),
            "exportTable" => {
                // Every table can be written as CSV.
                self.mode = "csv";
                self.gpkg_mode = "newFile";
                self.pick_export_table(table);
            }
            _ => self.a = calculation_fields(&table.dataset).last().map(|f| f.name.clone()).unwrap_or_default(),
        }
        Ok(())
    }

    /// Makes `table` the one Export Table writes, and names a GeoPackage's table after it.
    fn pick_export_table(&mut self, table: &Table) {
        self.export_table = Some((table.id, table.instance_id()));
        self.text = table.dataset.name.clone();
    }

    /// The standalone table the dialog acts on, as `"table"` names it in `p`; refused once another
    /// project is open, whose table of that id is another table.
    fn on_table(&self, s: &Session, mut p: Value) -> Result<Value, String> {
        match self.table {
            Some((opened, _)) if opened != s.opened => {
                Err(tl!("Another project is open now: open the dialog again from its table.").into())
            }
            Some((_, id)) => {
                p["table"] = json!(id);
                Ok(p)
            }
            None => Ok(p),
        }
    }

    /// The layer Add Field and Calculate Field act on: the one captured when they opened, else
    /// the active layer; None for a standalone table.
    fn field_target<'a>(&self, s: &'a Session) -> Option<&'a rustgis_engine::map::Layer> {
        if self.table.is_some() {
            return None;
        }
        match self.field_layer {
            Some((id, instance)) => self
                .field_map
                .as_ref()
                .filter(|owner| owner.holds(s))
                .and_then(|_| s.map().layer(id))
                .filter(|l| l.instance_id() == instance),
            None => s.active_layer.and_then(|id| s.map().layer(id)),
        }
    }

    /// Makes `l` the layer the dialog acts on, whatever is renamed or picked in Layers while it is
    /// open.
    fn hold_layer(&mut self, s: &Session, l: &rustgis_engine::map::Layer) {
        self.layer.clone_from(&l.name);
        self.field_layer = Some((l.id, l.instance_id()));
        self.field_map = Some(MapOwner::of(s));
    }

    /// The name of the layer or standalone table Add Field and Calculate Field act on; None once
    /// it is gone.
    fn field_target_name<'a>(&self, s: &'a Session) -> Option<&'a str> {
        match self.table {
            Some((opened, id)) => s.project.table(id).filter(|_| opened == s.opened).map(|t| t.name.as_str()),
            None => self.field_target(s).map(|l| l.name.as_str()),
        }
    }

    /// `p` with what Add Field, Calculate Field and Select By Attributes act on: `"table"` for a
    /// standalone table, else `"layer"` for the one they captured. Refused once that map or layer is
    /// gone, so nothing is written to or selected in another one.
    fn on_field(&self, s: &Session, p: Value) -> Result<Value, String> {
        let mut p = self.on_table(s, p)?;
        if self.table.is_some() {
            return Ok(p);
        }
        let Some((id, instance)) = self.field_layer else {
            return Ok(p);
        };
        // Rename Layer outlasts a rename of its map; the other dialogs don't.
        let renaming = self.open == Some("renameLayer");
        if !self.field_map.as_ref().is_some_and(|owner| if renaming { owner.in_view(s) } else { owner.holds(s) }) {
            return Err(tl!("The active project or map changed; reopen the dialog for the intended layer.").into());
        }
        if s.map().layer(id).is_none_or(|l| l.instance_id() != instance) {
            return Err(tl!("The layer is no longer in the map; reopen the dialog for the intended layer.").into());
        }
        p["layer"] = json!(id);
        Ok(p)
    }

    /// The group (`!is_service`) or service group a Rename dialog was opened on, while the map in
    /// view has it.
    fn group_in_view(&self, s: &Session, is_service: bool) -> Option<u32> {
        let id = self.layer.parse().ok()?;
        let map = s.map();
        let has = if is_service { map.service_groups.iter().any(|g| g.id == id) } else { map.group(id).is_some() };
        // Not another group that has the id now.
        (has && map.group_instances().get(&id) == self.opened_groups.get(&id)).then_some(id)
    }

    /// The group Rename Group or Rename Service Group acts on; refused once its map or the group
    /// is gone, or when opened without a group, so another one with its id isn't renamed.
    fn on_group(&self, s: &Session, is_service: bool) -> Result<u32, String> {
        if self.layer.parse::<u32>().is_err() {
            return Err(tl!("No group was chosen; reopen the dialog from the Layers pane.").into());
        }
        if !self.field_map.as_ref().is_some_and(|owner| owner.in_view(s)) {
            return Err(tl!("The active project or map changed; reopen the dialog for the intended group.").into());
        }
        let gone = || tl!("The group was removed from the map; reopen the dialog for the intended group.").into();
        self.group_in_view(s, is_service).ok_or_else(gone)
    }

    /// Opens a dialog on the current selection, capturing the target of CRS changes.
    pub fn open(&mut self, which: &str, s: &Session) -> Result<(), String> {
        self.open_for(which, s, None)
    }

    /// Opens Add Field, Calculate Field or Select By Attributes on layer `id`, as its attribute
    /// table asks: the layer stays the target while the dialog is open, whatever Layers selects.
    pub fn open_on_layer(&mut self, which: &str, s: &Session, id: u32) -> Result<(), String> {
        if !matches!(which, "addField" | "calculateField" | "selectByAttributes") {
            return Err(i18n::fmt("dialog '{which}' doesn't open on a layer", &[("which", which)]));
        }
        self.open_for(which, s, Some(id))
    }

    fn open_for(&mut self, which: &str, s: &Session, layer: Option<u32>) -> Result<(), String> {
        let active = match layer {
            Some(id) => s.map().layer(id),
            None => s.active_layer.and_then(|id| s.map().layer(id)),
        };
        let name: &'static str = match which {
            "selectByAttributes" => "selectByAttributes",
            "goToXY" => "goToXY",
            "createPointXY" => "createPointXY",
            "bookmark" => "bookmark",
            "addField" => "addField",
            "calculateField" => "calculateField",
            "renameLayer" => "renameLayer",
            "renameMap" => "renameMap",
            "renameLayout" => "renameLayout",
            "renameServiceGroup" => "renameServiceGroup",
            "renameGroup" => "renameGroup",
            // The coordinate systems window takes it over in `crsexplorer::show_for`, which runs before
            // `show` matches on the name, so it is never drawn here.
            "coordinateSystem" => "coordinateSystem",
            "projectProperties" => "projectProperties",
            "defineProjection" => "defineProjection",
            "addShapefile" => "addShapefile",
            "camera" => "camera",
            "addTiles" => "addTiles",
            "basemap" => "basemap",
            "body" => "body",
            "addSample" => "addSample",
            "layerTemplate" => "layerTemplate",
            "addPolyline" => "addPolyline",
            "addCsv" => "addCsv",
            "addDxf" => "addDxf",
            "findPlace" => "findPlace",
            "geocode" => "geocode",
            "addUrl" => "addUrl",
            "addService" => "addService",
            "addDatabase" => "addDatabase",
            // Add From Database with Load for editing ticked.
            "pgAddLayer" => "addDatabase",
            "pgSave" => "pgSave",
            "pgDiscard" => "pgDiscard",
            "gpkgAddLayer" => "gpkgAddLayer",
            "gpkgSave" => "gpkgSave",
            "gpkgDiscard" => "gpkgDiscard",
            "chooseConnection" => "chooseConnection",
            "s3" => "s3",
            "zarr" => "zarr",
            "exportLayer" => "exportLayer",
            // Export Features with PostGIS picked.
            "pgExportLayer" => "exportLayer",
            "saveProject" => "saveProject",
            "exportOrbit" => "exportOrbit",
            other => return Err(format!("unknown dialog '{other}'")),
        };
        if matches!(name, "addField" | "calculateField" | "renameLayer" | "exportLayer" | "defineProjection") && active.is_none() {
            return Err(tl!("select a layer in the Layers pane first").into());
        }
        if name == "exportLayer" && active.is_some_and(|l| l.is_raster()) {
            return Err(tl!("Export Features needs a vector layer (Data › Export Raster writes a raster)").into());
        }
        if matches!(name, "pgSave" | "pgDiscard") && !s.map().layers.iter().any(|l| l.postgis.is_some()) {
            return Err(tl!("the map has no PostGIS layer loaded for editing (Home › Add Data › Database…, Load for editing)").into());
        }
        if matches!(name, "gpkgSave" | "gpkgDiscard") && !s.map().layers.iter().any(|l| l.gpkg.is_some()) {
            return Err(tl!("the map has no GeoPackage layer loaded for editing (Home › Add Data › Edit GeoPackage Table…)").into());
        }
        if which == "pgExportLayer" && cfg!(target_arch = "wasm32") {
            return Err(tl!("PostGIS tables are edited in the desktop app").into());
        }
        if name == "exportOrbit" && cfg!(target_arch = "wasm32") {
            return Err(tl!("exporting an orbit needs the desktop app").into());
        }
        if name == "selectByAttributes" && s.map().layers.is_empty() {
            return Err(tl!("the map has no layers").into());
        }
        // Each opening is counted, kept across the reset a new dialog starts from.
        let opened = self.opened + 1;
        *self = Dialogs {
            open: Some(name),
            mode: "new",
            ask_focus: true,
            edit: which == "pgAddLayer",
            reset_collapse: true,
            opened,
            ..Dialogs::default()
        };
        self.layer = active.or_else(|| s.map().layers.first()).map(|l| l.name.clone()).unwrap_or_default();
        // Select By Attributes has a box for its layer, so it keeps the one it opens on however it
        // is opened, as Rename Layer does; Add Field and Calculate Field follow Layers unless a
        // layer was named.
        let captured = match name {
            "selectByAttributes" => active.or_else(|| s.map().layers.first()),
            "renameLayer" => active,
            "addField" | "calculateField" if layer.is_some() => active,
            _ => None,
        };
        if let Some(l) = captured {
            self.hold_layer(s, l);
        }
        match name {
            "defineProjection" => {
                self.projection_layer = active.map(|l| l.id);
                self.projection_map = Some(MapOwner::of(s));
                self.text = active.and_then(|l| l.dataset.crs).map(|c| c.definition_text()).unwrap_or_else(|| "EPSG:4326".into());
            }
            "projectProperties" => {
                self.text = s.project.coordinate_system.map(rustgis_engine::cmd::project::crs_text).unwrap_or_default();
                self.flag = s.project.crs_from_first_layer;
            }
            "addDxf" => {
                // A drawing never says its coordinate system: the map's, where it is drawn.
                self.text = map_crs(&s.map().projection);
                // Its blocks (图块) are drawn unless the user says otherwise.
                self.flag = true;
            }
            "goToXY" => {
                // The map's center, the longitude within ±180 even when the view has been panned
                // past the antimeridian.
                // In degrees, as every dialog opens afresh, the boxes' system noted.
                [self.a, self.b] = center_in(s.map(), "").unwrap_or_default();
                self.xy_named = xy_key(s.map(), "");
            }
            "bookmark" => self.text = rustgis_engine::cmd::navigate::new_bookmark_name(s.map()),
            "camera" => {
                let c = s.map().center_lonlat();
                self.a = format!("{:.5}", c.x);
                self.b = format!("{:.5}", c.y);
                self.c = format!("{:.0}", s.scale());
            }
            "addField" => self.b = "Double".into(),
            // The command's defaults: 60 frames once round, 640 × 400 points, 50 ms a frame.
            "exportOrbit" => [self.a, self.b, self.c, self.d, self.e] = ["60", "360", "640", "400", "50"].map(String::from),
            "calculateField" => {
                self.a = active.and_then(|l| calculation_fields(&l.dataset).last()).map(|f| f.name.clone()).unwrap_or_default()
            }
            "renameLayer" => self.text = active.map(|l| l.name.clone()).unwrap_or_default(),
            // Not the active layer's name: the Layers pane puts the group's id in `layer` next.
            "renameGroup" | "renameServiceGroup" => {
                self.layer.clear();
                self.field_map = Some(MapOwner::of(s));
                self.opened_groups.clone_from(s.map().group_instances());
            }
            // A file name can't hold a folder separator, which a project name may.
            "saveProject" => self.text = format!("{}.rgis", s.project.name.replace(['/', '\\'], "-")),
            "exportLayer" => {
                self.mode = if which == "pgExportLayer" { POSTGIS } else { "geojson" };
                self.gpkg_mode = "newFile";
                self.geoparquet = "1.1";
                self.spatial_order = None;
                self.selected_only = false;
                self.export_layer = active.map(|l| (l.id, l.instance_id()));
                // The GeoPackage table's name.
                self.text = active.map(|l| l.name.clone()).unwrap_or_default();
                #[cfg(not(target_arch = "wasm32"))]
                {
                    self.c = "public".into();
                    self.d = rustgis_engine::data::source::postgis::plain_name(&self.text, "layer");
                }
            }
            // The active layer when it is from PostGIS, else the first that is.
            "pgSave" | "pgDiscard" => {
                let pg = |l: &&rustgis_engine::map::Layer| l.postgis.is_some();
                let layer = active.filter(pg).or_else(|| s.map().layers.iter().find(pg));
                self.source_layer = layer.map(|l| l.id);
                self.source_instance = layer.map(|l| l.instance_id());
                self.source_map = Some(MapOwner::of(s));
            }
            "gpkgSave" | "gpkgDiscard" => {
                let gpkg = |l: &&rustgis_engine::map::Layer| l.gpkg.is_some();
                let layer = active.filter(gpkg).or_else(|| s.map().layers.iter().find(gpkg));
                self.source_layer = layer.map(|l| l.id);
                self.source_instance = layer.map(|l| l.instance_id());
                self.source_map = Some(MapOwner::of(s));
            }
            // A table of addresses is what's usually geocoded: picked by its id (`flag` says the
            // choice is a table), since names can repeat.
            "geocode" => {
                if let Some(t) = s.project.tables.last() {
                    (self.layer, self.flag) = (t.id.to_string(), true);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn source_owner(&self, s: &Session, prefix: &str) -> Result<(), String> {
        if !self.source_map.as_ref().is_some_and(|owner| owner.holds(s)) {
            let msg = if prefix == "pg" {
                tl!("The active project or map changed; reopen the PostGIS dialog for the intended layer.")
            } else {
                tl!("The active project or map changed; reopen the GeoPackage dialog for the intended layer.")
            };
            return Err(msg.into());
        }
        Ok(())
    }

    fn source_target(&self, s: &Session, prefix: &str) -> Result<u32, String> {
        self.source_owner(s, prefix)?;
        let id = self.source_layer.ok_or_else(|| {
            if prefix == "pg" { tl!("Choose a PostGIS layer").to_string() } else { tl!("Choose a GeoPackage layer").to_string() }
        })?;
        let matches = |l: &rustgis_engine::map::Layer| {
            let backed = if prefix == "pg" { l.postgis.is_some() } else { l.gpkg.is_some() };
            backed && Some(l.instance_id()) == self.source_instance
        };
        if !s.map().layer(id).is_some_and(matches) {
            let msg = if prefix == "pg" {
                tl!("The selected PostGIS layer is no longer available; choose a layer")
            } else {
                tl!("The selected GeoPackage layer is no longer available; choose a layer")
            };
            return Err(msg.to_string());
        }
        Ok(id)
    }
}

/// Calculate Field's command parameters, including the standalone table view's selected source
/// rows when it has any. Omitted rows mean every row.
pub(crate) fn calculation_params(app: &RustGisApp, p: Value) -> Result<Value, String> {
    let mut p = app.dialogs.on_field(&app.session, p)?;
    if let Some((_, id)) = app.dialogs.table
        && let Some(rows) = crate::table::calculation_rows_param(app, id)?
    {
        p["rows"] = rows;
    }
    Ok(p)
}

/// Whether `error` is a target refusal from [`Dialogs::source_target`], which a later valid
/// target (Redo restoring the layer) makes stale. Save failures and other errors aren't.
fn is_source_target_error(error: &str) -> bool {
    [
        tl!("The active project or map changed; reopen the GeoPackage dialog for the intended layer."),
        tl!("Choose a GeoPackage layer"),
        tl!("The selected GeoPackage layer is no longer available; choose a layer"),
        tl!("The active project or map changed; reopen the PostGIS dialog for the intended layer."),
        tl!("Choose a PostGIS layer"),
        tl!("The selected PostGIS layer is no longer available; choose a layer"),
    ]
    .contains(&error)
}

/// The map's center in longitude and latitude, for the coordinate systems window's filter on what
/// covers it: none where the view has no such point (the inverse fails) or the map is on another
/// body, whose places no Earth system's area holds.
fn explorer_center(map: &rustgis_engine::map::Map) -> Option<(f64, f64)> {
    map.body().is_earth().then(|| map.to_lonlat(map.camera.center)).flatten().map(|c| (c.x, c.y))
}

/// The layer of the window of the dialog `which`, the ones with windows of their own too.
/// (Reload Data is a modal, above the windows' layer: no layer of this name is shown for it.)
pub(crate) fn window_layer(which: &'static str) -> egui::LayerId {
    let window = match which {
        "calculateGeometry" => egui::Id::unique("geometry_calculator_compact"),
        "publicationWizard" => egui::Id::unique("publication_wizard"),
        "repairSource" => egui::Id::unique("repair_source"),
        "offlineConflicts" => egui::Id::unique("offline_conflicts"),
        _ => egui::Id::unique(("dialog", which)),
    };
    egui::LayerId::new(egui::Order::Middle, window)
}

/// Counts down [`Dialogs::raise_in`] and then raises the window of the dialog `which`.
fn raise_over_pop_up(app: &mut RustGisApp, ctx: &egui::Context, which: &'static str) {
    if app.dialogs.raise_in == 0 {
        return;
    }
    app.dialogs.raise_in -= 1;
    ctx.request_repaint();
    if app.dialogs.raise_in == 0 {
        ctx.move_to_top(window_layer(which));
    }
}

/// Draws the active dialog and leaves it open on validation failure or a newly opened dialog.
pub fn show(app: &mut RustGisApp, ctx: &egui::Context) {
    // From the app's first frame, so a dialog's first frame has the focus it began with.
    record_focus_at_pass_start(ctx);
    crate::crsexplorer::show_for(app, ctx, explorer_center(app.session.map()));
    crate::move_token::forget_closed(app, ctx);
    let Some(which) = app.dialogs.open else {
        app.dialogs.cancel = None;
        app.dialogs.raise_in = 0;
        return;
    };
    // Cancelled by Escape: closed before it is drawn, so nothing else in this frame submits it.
    // Only the one it was pressed in, should another have taken its place since.
    if app.dialogs.cancel.take() == Some(which) {
        closed(app, which);
        ctx.request_repaint();
        return;
    }
    raise_over_pop_up(app, ctx, which);
    if which == "calculateGeometry" {
        crate::geometrycalc::show(app, ctx);
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if which == "reloadData" {
        crate::reloaddata::show(app, ctx);
        return;
    }
    if which == "publicationWizard" {
        crate::publicationwizard::show(app, ctx);
        return;
    }
    if which == "repairSource" {
        crate::repairsource::show(app, ctx);
        return;
    }
    if which == "offlineConflicts" {
        crate::conflictsui::show(app, ctx);
        return;
    }
    let title = match which {
        "selectByAttributes" => "Select By Attributes",
        "goToXY" => "By Coordinates",
        "createPointXY" => "Create Point by Coordinates",
        "bookmark" => "New Bookmark",
        "addField" => "Add Field",
        "calculateField" => "Calculate Field",
        "projectProperties" => "Project Properties",
        "defineProjection" => "Define Projection",
        "addShapefile" => "Import Shapefile with Projection",
        "camera" => "Camera",
        "addTiles" => "Add Tile Layer",
        "extractTiles" => "Extract PMTiles",
        "basemap" => "Basemap",
        "body" => "Celestial Body",
        "addSample" => "Add Sample Data",
        "layerTemplate" => "Layer Template",
        "addPolyline" => "Add Encoded Polyline",
        "addCsv" => "Add Delimited Text",
        "addDxf" => "Import DXF",
        "findPlace" => "By Place or Address",
        "geocode" => "Geocode Addresses",
        "addUrl" => "Add Data From URL",
        "addService" => "Add From Service",
        "addDatabase" => "Add From Database",
        "pgSave" => "Save to PostGIS",
        "pgDiscard" => "Discard PostGIS Edits",
        "gpkgAddLayer" => "Edit GeoPackage Table",
        "gpkgSave" => "Save to GeoPackage",
        "gpkgDiscard" => "Discard GeoPackage Edits",
        "newConnection" => "New Connection",
        "editConnection" => "Edit Connection",
        "chooseConnection" => "Choose Connection",
        "s3" => "S3 Buckets",
        "s3Connections" => "Choose S3 connection",
        "zarr" => "Add Zarr Variable",
        "exportLayer" => "Export Features",
        "exportTable" => "Export Table",
        "saveProject" => "Save Project As",
        "exportOrbit" => "Export Orbit",
        "renameMap" => "Rename Map",
        "renameLayout" => "Rename Layout",
        "renameServiceGroup" => "Rename Service Group",
        "renameGroup" => "Rename Group",
        _ => "Rename Layer",
    };

    let is_add_service = which == "addService";

    let t = Tokens::get(ctx);
    let mut open = true;
    let mut close = false;

    let window_id = egui::Id::unique(("dialog", which));

    if app.dialogs.reset_collapse {
        let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ctx, window_id.with("collapsing"), true);
        state.set_open(true);
        state.store(ctx);
        app.dialogs.reset_collapse = false;
        // Opened, it starts with nothing focused (#2599): the ribbon button or another pane's box
        // that had the focus would otherwise keep Enter from running it, and take that Enter too.
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
    }

    let preferred_width = match which {
        "zarr" => 660.0,
        "addTiles" | "extractTiles" | "addUrl" | "addService" | "s3" => 560.0,
        "newConnection" | "editConnection" | "chooseConnection" | "s3Connections" => 520.0,
        _ => 440.0,
    };
    let frame = egui::Frame::window(&ctx.global_style());
    let width = crate::widgets::dialog_width(ctx, preferred_width, frame);
    let touch = app.touch.is_some();
    let compact = touch || width < preferred_width;
    let window = egui::Window::new(tl!(title)).id(window_id).frame(frame).open(&mut open).collapsible(is_add_service).resizable(false);
    let window = if compact {
        let outer_width = width + frame.total_margin().sum().x;
        window.min_width(outer_width).max_width(outer_width)
    } else if is_add_service {
        window.auto_sized()
    } else {
        window
    };
    let window = if touch {
        // Recenter after a rotation or keyboard resize.
        window.anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
    } else {
        // Even a compact desktop dialog remembers where it was moved.
        window.pivot(Align2::CENTER_CENTER).default_pos(ctx.content_rect().center() + vec2(0.0, -40.0))
    };
    let mut contents = |ui: &mut egui::Ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        match which {
            "selectByAttributes" => close = select_by_attributes(app, ui, &t),
            "createPointXY" => create_point_xy(app, ui),
            "goToXY" => {
                // UTM and MGRS are the Earth's grids, so another body's map offers degrees alone.
                // A grid reference, once typed, is where Go goes: the X and Y boxes gray out.
                let earth = app.session.map().body().is_earth();
                let by_grid = earth && !app.dialogs.text.trim().is_empty();
                let (systems, left_out) = xy_systems(app.session.map());
                // A system gone (its layer removed or renamed) leaves degrees, and the boxes empty:
                // their numbers were in that system, not degrees.
                if !systems.iter().any(|(id, _)| *id == app.dialogs.xy_system) {
                    if !app.dialogs.xy_system.is_empty() {
                        app.dialogs.a.clear();
                        app.dialogs.b.clear();
                    }
                    app.dialogs.xy_system.clear();
                    app.dialogs.xy_named = xy_key(app.session.map(), "");
                }
                // The same entry naming another system now (the map's projection changed, or a
                // layer's system was defined): the boxes take the center in it, or are emptied.
                let named = xy_key(app.session.map(), &app.dialogs.xy_system);
                if named != app.dialogs.xy_named {
                    [app.dialogs.a, app.dialogs.b] = center_in(app.session.map(), &app.dialogs.xy_system).unwrap_or_default();
                    app.dialogs.xy_named = named;
                }
                let degrees = app.dialogs.xy_system.is_empty();
                egui::Grid::new("xy").num_columns(2).spacing(vec2(10.0, 8.0)).show(ui, |ui| {
                    if systems.len() > 1 {
                        let input_label = ui.label(tl!("Coordinates in"));
                        let shown = systems.iter().find(|(id, _)| *id == app.dialogs.xy_system).map(|(_, l)| l.clone()).unwrap_or_default();
                        let mut picked = None;
                        egui::ComboBox::from_id_salt("xy_system")
                            .selected_text(shown)
                            .width(300.0)
                            .show_ui(ui, |ui| {
                                for (id, label) in &systems {
                                    if ui.selectable_label(*id == app.dialogs.xy_system, label).clicked() {
                                        picked = Some(id.clone());
                                    }
                                }
                                // Said, not dropped quietly: the systems past the first ones listed.
                                if left_out > 0 {
                                    let n = left_out.to_string();
                                    ui.label(
                                        egui::RichText::new(crate::i18n::fmt(
                                            "{n} more systems of layers not listed; map.goToXY takes any by its layer's name",
                                            &[("n", &n)],
                                        ))
                                        .color(t.text_dim),
                                    );
                                }
                            })
                            .response
                            .labelled_by(input_label.id);
                        if let Some(id) = picked.filter(|id| *id != app.dialogs.xy_system) {
                            // The boxes show the map's center in the system picked; empty when it
                            // has none there, so numbers in the old system aren't read in the new.
                            [app.dialogs.a, app.dialogs.b] = center_in(app.session.map(), &id).unwrap_or_default();
                            app.dialogs.xy_named = xy_key(app.session.map(), &id);
                            app.dialogs.xy_system = id;
                        }
                        ui.end_row();
                    }
                    let (x, y, x_hint, y_hint) = if degrees {
                        (tl!("Longitude (X)"), tl!("Latitude (Y)"), "-74.006 · 74°0′22″W", "40.7128 · 40°42′46″N")
                    } else {
                        (tl!("Easting (X)"), tl!("Northing (Y)"), "2600000", "1200000")
                    };
                    let input_label = ui.label(x);
                    let edit = ui
                        .add_enabled(!by_grid, egui::TextEdit::singleline(&mut app.dialogs.a).hint_text(x_hint).desired_width(300.0))
                        .labelled_by(input_label.id);
                    // Grayed out it can't take the focus: the position below does.
                    if !by_grid {
                        focus_dialog_text(app, ui, edit.id, app.dialogs.a.chars().count());
                    }
                    ui.end_row();
                    let input_label = ui.label(y);
                    ui.add_enabled(!by_grid, egui::TextEdit::singleline(&mut app.dialogs.b).hint_text(y_hint).desired_width(300.0))
                        .labelled_by(input_label.id);
                    ui.end_row();
                    if earth {
                        let input_label = ui.label(tl!("Or position"));
                        let edit = ui
                            .add(
                                egui::TextEdit::singleline(&mut app.dialogs.text)
                                    .hint_text("18TWL8395907350 · 2600000 mE 1200000 mN EPSG:2056")
                                    .desired_width(300.0),
                            )
                            .labelled_by(input_label.id);
                        if by_grid {
                            focus_dialog_box(app, ui, edit.id);
                        }
                        ui.end_row();
                    }
                    let input_label = ui.label(tl!("Scale 1:"));
                    ui.add(egui::TextEdit::singleline(&mut app.dialogs.c).hint_text(tl!("keep current")).desired_width(300.0))
                        .labelled_by(input_label.id);
                    ui.end_row();
                });
                // Below the boxes, wrapped to the dialog's width rather than widening it.
                let hint = match (earth, degrees) {
                    (true, true) => tl!(
                        "Degrees as decimals or degrees, minutes and seconds; or a UTM or MGRS reference, or an easting and northing with their system as the map's right-click menu copies them, in place of both."
                    ),
                    (true, false) => tl!(
                        "The easting and northing in the system chosen; or a UTM or MGRS reference, or an easting and northing with their system, in place of both."
                    ),
                    (false, _) => tl!("Degrees as decimals or degrees, minutes and seconds."),
                };
                ui.label(egui::RichText::new(hint).weak());
                close = buttons(app, ui, "Go", |app| {
                    let grid = app.dialogs.text.trim();
                    let mut p = if app.session.map().body().is_earth() && !grid.is_empty() {
                        json!({"position": grid})
                    } else if app.dialogs.xy_system.is_empty() {
                        json!({"lon": app.dialogs.a.trim(), "lat": app.dialogs.b.trim()})
                    } else {
                        json!({"x": app.dialogs.a.trim(), "y": app.dialogs.b.trim(), "crs": app.dialogs.xy_system})
                    };
                    // The command refuses a scale it can't use: commas go only where they group
                    // thousands (50,000), so a decimal comma (1,5) is refused, not read as 15.
                    let scale = scale_text(&app.dialogs.c);
                    if !scale.is_empty() {
                        p["scale"] = json!(scale);
                    }
                    app.run("map.goToXY", p).map(|_| ())
                });
            }
            "addShapefile" => {
                ui.label(tl!("Choose the source coordinate system before importing. It replaces a missing or incorrect .prj without changing the original file."));
                let input_label = ui.label(tl!("Source coordinate system"));
                let recent = app.ui.recent_crs.clone();
                let favorites = app.ui.favorite_crs.clone();
                let width = ui.available_width();
                let (response, _) = crate::crspicker::crs_box(
                    ui,
                    "addShapefile",
                    &mut app.dialogs.text,
                    &recent,
                    &favorites,
                    crate::crspicker::Offer::All,
                    width,
                    "EPSG:2263",
                    &t,
                );
                let response = response.labelled_by(input_label.id);
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, tl!("Source coordinate system")));
                ui.label(tl!("In the browser, pick the .shp and .dbf together, with any sidecars, or pick a ZIP. The override applies to every Shapefile in the ZIP."));
                close = buttons(app, ui, "Choose File…", |app| {
                    let crs = app.dialogs.text.trim().to_string();
                    // Remembered once a file is picked (`ui.importShapefile`).
                    app.run("ui.importShapefile", json!({"crs": crs}))?;
                    Ok(())
                });
            }
            "defineProjection" => {
                ui.label(egui::RichText::new(crate::i18n::shaped(&app.dialogs.layer)).strong());
                ui.label(tl!("Interpret the layer's native coordinates in this coordinate system. This changes where it draws; the source file is unchanged."));
                let input_label = ui.label(tl!("Source coordinate system"));
                let recent = app.ui.recent_crs.clone();
                let favorites = app.ui.favorite_crs.clone();
                let width = ui.available_width();
                let (label, _) = crate::crspicker::crs_box(
                    ui,
                    "defineProjection",
                    &mut app.dialogs.text,
                    &recent,
                    &favorites,
                    crate::crspicker::Offer::All,
                    width,
                    "EPSG:2263",
                    &t,
                );
                let label = label.labelled_by(input_label.id);
                label.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, tl!("Source coordinate system")));
                ui.label(egui::RichText::new(tl!("Geometry lost during import cannot be recovered here. Use Import Original File to choose its coordinate system before reading it. Streamed layers must first be loaded into memory.")).weak());
                if ui.button(tl!("Import Original File…")).clicked() {
                    let crs = app.dialogs.text.clone();
                    if app.dialogs.open("addShapefile", &app.session).is_ok() {
                        app.dialogs.text = crs;
                    }
                }
                close = buttons(app, ui, "Apply", |app| {
                    if !app.dialogs.projection_map.as_ref().is_some_and(|owner| owner.holds(&app.session)) {
                        return Err(tl!("The active project or map changed; reopen Define Projection for the intended layer.").into());
                    }
                    let id = app.dialogs.projection_layer.ok_or(tl!("No layer selected"))?;
                    let crs = app.dialogs.text.trim().to_string();
                    app.run("layer.defineProjection", json!({"layer": id, "crs": crs}))?;
                    app.remember_crs_if_listed(&crs);
                    Ok(())
                });
            }
            "projectProperties" => {
                ui.label(egui::RichText::new(crate::i18n::shaped(&app.session.project.name)).strong());
                ui.label(tl!("New maps are drawn in the project's coordinate system, and new empty layers hold their coordinates in it. Maps and layers already in the project keep theirs."));
                let input_label = ui.label(tl!("Coordinate system"));
                let recent = app.ui.recent_crs.clone();
                let favorites = app.ui.favorite_crs.clone();
                let width = ui.available_width();
                let (r, taken) = crate::crspicker::crs_box(
                    ui,
                    "projectProperties",
                    &mut app.dialogs.text,
                    &recent,
                    &favorites,
                    crate::crspicker::Offer::All,
                    width,
                    tl!("None: new maps in Web Mercator"),
                    &t,
                );
                let r = r.labelled_by(input_label.id);
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, tl!("Coordinate system")));
                // Read once the text is taken (the box left, a row picked, or the dialog opened on
                // it), not as it is typed: a WKT or PROJ definition costs a conversion to build,
                // and each one read takes a place in the run's table of typed systems for good.
                let typed = app.dialogs.text.trim().to_string();
                let cached = app.dialogs.project_crs_said.clone();
                let committed = taken || r.lost_focus() || cached.is_none();
                let said = match cached {
                    Some((text, said)) if text == typed => said,
                    _ if !committed => None,
                    _ => {
                        let said = match (!typed.is_empty()).then(|| rustgis_engine::data::raster::Crs::parse_typed(&typed)) {
                            Some(Ok(crs)) => rustgis_engine::cmd::navigate::map_projection_for(crs)
                                .err()
                                .map(|why| (i18n::fmt("New maps stay in Web Mercator: {why}", &[("why", &why)]), false)),
                            Some(Err(e)) => Some((e, true)),
                            None => None,
                        };
                        app.dialogs.project_crs_said = Some((typed.clone(), said.clone()));
                        said
                    }
                };
                if let Some((text, error)) = said {
                    ui.label(egui::RichText::new(text).color(if error { t.red } else { t.text_dim }));
                }
                ui.checkbox(&mut app.dialogs.flag, tl!("While it has none, take it from the first layer added"));
                close = buttons(app, ui, "Apply", |app| {
                    let crs = app.dialogs.text.trim().to_string();
                    app.run("project.coordinateSystem", json!({"crs": crs, "fromFirstLayer": app.dialogs.flag}))?;
                    if !crs.is_empty() {
                        app.remember_crs_if_listed(&crs);
                    }
                    Ok(())
                });
            }
            "basemap" | "body" | "addSample" | "layerTemplate" => {
                // Menu items close their nearest closable parent. Keep that local to the
                // gallery so picking an item doesn't persistently collapse the Window's body.
                let gallery = ui.scope_builder(egui::UiBuilder::new().closable(), |ui| {
                    if which == "basemap" {
                        egui::ScrollArea::vertical().max_height((ctx.content_rect().height() - 180.0).max(120.0)).show(ui, |ui| {
                            crate::ribbon::basemap_gallery(ui, app);
                        });
                    } else if which == "body" {
                        crate::ribbon::body_menu(ui, app);
                    } else if which == "addSample" {
                        crate::ribbon::sample_data_gallery(ui, app);
                    } else {
                        crate::ribbon::layer_templates_gallery(ui, app);
                    }
                });
                close = gallery.response.should_close();
            }
            "addPolyline" => {
                ui.label(tl!("Encoded polyline"));
                ui.add(text_box(&mut app.dialogs.text).desired_width(f32::INFINITY).desired_rows(3));
                ui.label(tl!("Name"));
                ui.text_edit_singleline(&mut app.dialogs.a);
                ui.checkbox(&mut app.dialogs.flag, tl!("Precision 6 (OSRM, Valhalla)"));
                close = buttons(app, ui, "Add", |app| {
                    let mut p = json!({"polyline": app.dialogs.text.trim(), "precision": if app.dialogs.flag { 6 } else { 5 }});
                    if !app.dialogs.a.trim().is_empty() {
                        p["name"] = json!(app.dialogs.a.trim());
                    }
                    app.run("layer.addEncodedPolyline", p).map(|_| ())
                });
            }
            "addTiles" => close = add_tiles(app, ui),
            "extractTiles" => close = crate::extracttiles::show(app, ui),
            "addCsv" => close = add_csv(app, ui),
            "addDxf" => close = add_dxf(app, ui),
            "findPlace" => close = crate::geocodeui::find_place(app, ui),
            "geocode" => close = crate::geocodeui::geocode(app, ui),
            "addUrl" => close = add_url(app, ui),
            "addService" => close = add_service(app, ui),
            "addDatabase" => close = add_database(app, ui),
            "pgSave" => close = pg_save(app, ui),
            "pgDiscard" => close = pg_discard(app, ui),
            "gpkgAddLayer" => close = gpkg_add_layer(app, ui),
            "gpkgSave" => close = gpkg_save(app, ui),
            "gpkgDiscard" => close = gpkg_discard(app, ui),
            "newConnection" | "editConnection" => close = crate::connectionui::dialog(app, ui),
            "chooseConnection" => close = crate::connectionui::chooser(app, ui),
            "s3" => crate::s3ui::dialog(app, ui),
            "s3Connections" => close = crate::connectionui::s3_chooser(app, ui),
            "zarr" => close = crate::zarrui::dialog(app, ui),
            "exportLayer" => close = export_data(app, ui, false),
            "exportTable" => close = export_data(app, ui, true),
            "camera" => {
                let mut first = None;
                egui::Grid::new("cam").num_columns(2).spacing(vec2(10.0, 8.0)).show(ui, |ui| {
                    for (label, v) in
                        [("Longitude", &mut app.dialogs.a), ("Latitude", &mut app.dialogs.b), ("Scale 1:", &mut app.dialogs.c)]
                    {
                        let input_label = ui.label(tl!(label));
                        let edit = ui.add(egui::TextEdit::singleline(v).desired_width(160.0)).labelled_by(input_label.id);
                        first.get_or_insert(edit.id);
                        ui.end_row();
                    }
                    ui.label(tl!("Projection"));
                    ui.label(app.session.map().projection.label());
                    ui.end_row();
                });
                if let Some(longitude) = first {
                    focus_dialog_text(app, ui, longitude, app.dialogs.a.chars().count());
                }
                close = buttons(app, ui, "Apply", |app| {
                    // Empty keeps the current value; anything else must be a number.
                    let n = parse_number_field;
                    let (lon, lat, scale) = (n(&app.dialogs.a, "Longitude")?, n(&app.dialogs.b, "Latitude")?, n(&app.dialogs.c, "Scale")?);
                    app.run("map.camera", json!({"lon": lon, "lat": lat, "scale": scale})).map(|_| ())
                });
            }
            "exportOrbit" => {
                ui.label(tl!("Turns the view about its centre, keeping its scale and pitch, and writes a frame a step: a .gif loops, a .zip holds the frames as PNGs."));
                egui::Grid::new("orbit").num_columns(2).spacing(vec2(10.0, 8.0)).show(ui, |ui| {
                    let d = &mut app.dialogs;
                    for (label, v) in [
                        ("Frames", &mut d.a),
                        ("Turn (degrees)", &mut d.b),
                        ("Width (points)", &mut d.c),
                        ("Height (points)", &mut d.d),
                        ("Frame time (ms, GIF)", &mut d.e),
                    ] {
                        let input_label = ui.label(tl!(label));
                        ui.add(egui::TextEdit::singleline(v).desired_width(120.0)).labelled_by(input_label.id);
                        ui.end_row();
                    }
                });
                // A file picker cancelled keeps the dialog open, the values typed still in it:
                // `ui.exportOrbit` answers null when no file was picked.
                let mut picked = true;
                close = buttons_enabled(app, ui, "Export…", !app.dialogs.orbit_picking, |app| {
                    // Empty keeps the command's default; anything else must be a number, which
                    // the command checks against its range.
                    let mut p = json!({});
                    let d = &app.dialogs;
                    for (key, label, v) in [
                        ("frames", "Frames", &d.a),
                        ("turn", "Turn", &d.b),
                        ("width", "Width", &d.c),
                        ("height", "Height", &d.d),
                        ("speed", "Frame time", &d.e),
                    ] {
                        if let Some(n) = parse_number_field(v, label)? {
                            p[key] = json!(n);
                        }
                    }
                    picked = !app.run("ui.exportOrbit", p)?.is_null();
                    Ok(())
                }) && picked;
            }
            "bookmark" => {
                name_box(app, ui, tl!("Name"));
                // What the place is (#351); Enter creates the bookmark, Shift+Enter starts a line.
                ui.label(tl!("Description"));
                let hint = tl!("Optional. Shift+Enter starts a new line.");
                ui.add(text_box(&mut app.dialogs.a).hint_text(hint).desired_rows(3).desired_width(f32::INFINITY));
                close = buttons(app, ui, "Create", |app| {
                    app.run("bookmark.add", json!({"name": app.dialogs.text, "description": app.dialogs.a})).map(|_| ())
                });
            }
            "addField" => {
                field_target_label(app, ui);
                egui::Grid::new("af").num_columns(2).spacing(vec2(10.0, 8.0)).show(ui, |ui| {
                    let input_label = ui.label(tl!("Field name"));
                    let name = ui.add(egui::TextEdit::singleline(&mut app.dialogs.a).desired_width(220.0)).labelled_by(input_label.id);
                    focus_dialog_box(app, ui, name.id);
                    ui.end_row();
                    let input_label = ui.label(tl!("Data type"));
                    // Each type as the command names it, and as the interface shows it.
                    let types = [
                        ("Long", tl!("Long")),
                        ("Double", tl!("Double")),
                        ("Text", tl!("Text")),
                        ("Boolean", tl!("Boolean")),
                        ("Date", tl!("Date")),
                        ("DateTime", tl!("Date and time")),
                    ];
                    let shown = types
                        .iter()
                        .find(|(ty, _)| *ty == app.dialogs.b)
                        .map_or_else(|| app.dialogs.b.clone(), |(_, label)| label.to_string());
                    egui::ComboBox::from_id_salt("af_type")
                        .selected_text(shown)
                        .show_ui(ui, |ui| {
                            for (ty, label) in &types {
                                ui.selectable_value(&mut app.dialogs.b, ty.to_string(), label.to_string());
                            }
                        })
                        .response
                        .labelled_by(input_label.id);
                    ui.end_row();
                });
                close = buttons(app, ui, "Add", |app| {
                    let p = app.dialogs.on_field(&app.session, json!({"name": app.dialogs.a, "type": app.dialogs.b}))?;
                    crate::table::add_field(app, p)
                });
            }
            "calculateField" => {
                /// The data Calculate Field reads: the table's it was opened on, else its layer's.
                fn data(app: &crate::RustGisApp) -> Option<&rustgis_engine::data::Dataset> {
                    data_of(&app.dialogs, &app.session)
                }
                /// The same, from the dialog and the session apart, so the box can be written
                /// while it's read.
                fn data_of<'a>(dialogs: &Dialogs, session: &'a rustgis_engine::Session) -> Option<&'a rustgis_engine::data::Dataset> {
                    match dialogs.table {
                        Some((opened, id)) => session.project.table(id).filter(|_| opened == session.opened).map(|t| &t.dataset),
                        None => dialogs.field_target(session).map(|l| &l.dataset),
                    }
                }
                field_target_label(app, ui);
                let fields: Vec<String> = data(app).map(|d| calculation_fields(d).map(|f| f.name.clone()).collect()).unwrap_or_default();
                ui.horizontal(|ui| {
                    let input_label = ui.label(tl!("Field"));
                    egui::ComboBox::from_id_salt("cf_field")
                        .selected_text(app.dialogs.a.clone())
                        .width(220.0)
                        .show_ui(ui, |ui| {
                            for f in &fields {
                                ui.selectable_value(&mut app.dialogs.a, f.clone(), f);
                            }
                        })
                        .response
                        .labelled_by(input_label.id);
                });
                let input_label = ui.label(format!("{} =", app.dialogs.a));
                // Suggestions as it's typed: the fields, functions, variables and keywords (#1240).
                let ds = data_of(&app.dialogs, &app.session);
                fn style(edit: egui::TextEdit<'_>) -> egui::TextEdit<'_> {
                    edit.hint_text(tl!("e.g.  pop_est / 1000000   or   upper(name) || ' ' || round(area, 1)"))
                        .char_limit(rustgis_engine::data::query::MAX_LEN)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(f32::INFINITY)
                }
                let id = egui::Id::unique("cf_expression");
                crate::exprcomplete::expr_edit(ui, id, &mut app.dialogs.text, ds, style).labelled_by(input_label.id);
                focus_dialog_box(app, ui, id);
                // Read once no suggestion is offered: a word still being chosen isn't an error yet.
                let text = app.dialogs.text.trim();
                // Once it reads, what it would write in the rows Calculate writes first (#2817):
                // the first three of the layer or standalone table selection, in the order
                // Calculate takes it, else the first three. Include the same selection checks
                // which can refuse the edit (#2837, #5559).
                let layer = app.dialogs.field_target(&app.session);
                let selected = match app.dialogs.table {
                    Some((_, id)) => crate::table::calculation_rows(app, id),
                    None => Ok(layer.map_or(&[][..], |l| &l.selection[..])),
                };
                let design = layer.map(|l| &l.design);
                let field = Some(&app.dialogs.a).filter(|a| fields.contains(a));
                let ds = data_of(&app.dialogs, &app.session).filter(|_| !text.is_empty() && !crate::exprcomplete::offering(ui, id));
                // The rows it previews, taken before the cache below is borrowed: a standalone
                // table's selection is read through the whole app.
                // A selected row the layer no longer has gets nothing written: it takes no place.
                let rows = selected.map(|selected| -> Vec<usize> {
                    let len = ds.map_or(0, |d| d.features.len());
                    if selected.is_empty() {
                        (0..PREVIEW_ROWS).collect()
                    } else {
                        selected.iter().copied().filter(|r| *r < len).take(PREVIEW_ROWS).collect()
                    }
                });
                let calculation = &mut app.dialogs.calculation;
                let reads = ds.map(|d| {
                    let rows = rows?;
                    // Read once per change, not per frame: one with an area looks at every geometry.
                    let calc = calculation.of(text, d)?;
                    match field.and_then(|f| d.field_index(f)) {
                        Some(fi) => rustgis_engine::cmd::edit::preview_checked(calc, d, fi, &rows, design).map(Some),
                        None => Ok(None),
                    }
                });
                match reads {
                    Some(Err(e)) => {
                        let t = Tokens::get(ui.ctx());
                        crate::diagnosticlog::invalid_expression(ui, &e, &t);
                    }
                    Some(Ok(Some(preview))) if !preview.is_empty() => {
                        ui.label(egui::RichText::new(calculation_preview(&preview)).small());
                    }
                    _ => {}
                }
                let help = tl!(
                    "Fields, numbers, 'text', + - * / % ^, || to join text, comparisons, CASE and functions such as round(), upper(), if() or scale_linear(). Applies to the selected rows, or every row when none is selected."
                );
                ui.label(egui::RichText::new(help).small().weak());
                close = buttons(app, ui, "Calculate", |app| {
                    if !fields.contains(&app.dialogs.a) {
                        return Err(tl!("Choose a field from the list: the previous choice is missing or shadowed by an earlier field with the same name ignoring case.").into());
                    }
                    let p = calculation_params(app, json!({"field": app.dialogs.a, "expression": app.dialogs.text}))?;
                    app.run("edit.calculateField", p).map(|_| ())
                });
            }
            "saveProject" => close = save_project(app, ui),
            // An empty or unchanged name just closes, while the map or layout is still there.
            "renameMap" | "renameLayout" => {
                name_box(app, ui, tl!("Name"));
                close = buttons(app, ui, "Rename", |app| {
                    let new = app.dialogs.text.trim().to_string();
                    let (project, opened_on) = (&app.session.project, app.dialogs.renamed_instance);
                    let r = if which == "renameMap" {
                        let gone = tl!("The map is no longer in the project; reopen the dialog for the intended map.");
                        let map = project.maps.iter().find(|m| Some(m.instance_id()) == opened_on).ok_or(gone)?;
                        if new.is_empty() || new == map.name {
                            return Ok(());
                        }
                        let name = map.name.clone();
                        app.run("map.rename", json!({"map": name, "name": new}))
                    } else {
                        let gone = tl!("The layout is no longer in the project; reopen the dialog for the intended layout.");
                        let (at, layout) =
                            project.layouts.iter().enumerate().find(|(_, l)| Some(l.instance_id()) == opened_on).ok_or(gone)?;
                        if new.is_empty() || new == layout.name {
                            return Ok(());
                        }
                        app.run("layout.rename", json!({"layout": at, "newName": new}))
                    };
                    r.map(|_| ())
                });
            }
            "renameServiceGroup" | "renameGroup" => {
                let is_service = which == "renameServiceGroup";
                name_box(app, ui, tl!("Name"));
                close = buttons(app, ui, "Rename", |app| {
                    let group = app.dialogs.on_group(&app.session, is_service)?;
                    let command = if is_service { "service.group" } else { "group.set" };
                    app.run(command, json!({"group": group, "name": app.dialogs.text})).map(|_| ())
                });
            }
            _ => {
                name_box(app, ui, tl!("Name"));
                close = buttons(app, ui, "Rename", |app| {
                    let p = app.dialogs.on_field(&app.session, json!({"name": app.dialogs.text}))?;
                    app.run("layer.rename", p).map(|_| ())
                });
            }
        }
        if let Some(e) = &app.dialogs.error {
            match i18n::file_size_error(e, i18n::fmt) {
                Some(translated) => {
                    ui.label(egui::RichText::new(translated).color(t.red));
                }
                None => {
                    ui.push_id("dialog_error", |ui| crate::diagnosticlog::error_line(ui, e, |text| text.color(t.red)));
                }
            }
        }
        if let Some(i) = &app.dialogs.info {
            ui.label(egui::RichText::new(i).color(t.green));
        }
    };
    let shown = window.show(ctx, |ui| {
        if compact {
            // Keep tall forms and rows with minimum widths reachable in compact dialogs.
            egui::ScrollArea::both().auto_shrink([false, true]).show(ui, contents);
        } else {
            contents(ui);
        }
    });
    let forward = std::mem::take(&mut app.dialogs.forward);
    // Where the table's window is inside the app (the browser), picking rows in it raises the
    // table over Add Field and Calculate Field, which work on those rows: raise them again only
    // when the detached table is above them, so unrelated windows can still come to the front
    // (#5572).
    let over_table = matches!(which, "addField" | "calculateField") && app.table.window.out && ctx.embed_viewports();
    if let Some(shown) = shown.filter(|s| forward || (over_table && detached_table_above(ctx, s.response.layer_id))) {
        ctx.move_to_top(shown.response.layer_id);
        ctx.request_repaint();
    }
    if (!open || close) && app.dialogs.open == Some(which) {
        closed(app, which);
    }
}

/// Closes the dialog `which`, dropping what was read for it.
fn closed(app: &mut RustGisApp, which: &str) {
    app.dialogs.open = None;
    // Its values read are dropped with the dialog.
    app.dialogs.values = Default::default();
    // And so is a count still on its way (dropping it stops the worker).
    app.dialogs.matching = Default::default();
    app.dialogs.calculation = Default::default();
    // The forms their own modules keep, as their Cancel drops them (a listing on its way with it).
    app.dialogs.geometry = None;
    app.dialogs.repair = None;
    // The password typed.
    if matches!(which, "addDatabase" | "exportLayer") {
        app.dialogs.b.clear();
    }
    if matches!(which, "addUrl" | "addTiles" | "addService") {
        app.dialogs.move_token = Default::default();
        app.dialogs.text.clear();
    }
    if which == "addCsv" {
        app.dialogs.csv = None;
    }
    // A package's listing still on its way: its answer is dropped with the dialog.
    #[cfg(not(target_arch = "wasm32"))]
    {
        app.dialogs.listing = None;
    }
    if which == "addDxf" {
        app.dialogs.dxf = None;
    }
    // Drawings picked or dropped together: the next opens as one closes.
    if which == "addDxf"
        && let Some(next) = app.ui.dxf_waiting.pop_front()
        && app.dialogs.open("addDxf", &app.session).is_ok()
    {
        app.dialogs.dxf = Some(next);
    }
}

/// Whether the detached attribute table's window is visible and currently stacked above `dialog`.
fn detached_table_above(ctx: &egui::Context, dialog: egui::LayerId) -> bool {
    let table = egui::LayerId::new(egui::Order::Middle, egui::Id::unique(("detached_window", "table")));
    ctx.memory(|m| {
        m.areas().visible_last_frame(&table) && {
            let mut seen = m.layer_ids().filter(|&l| l == dialog || l == table);
            seen.next() == Some(dialog) && seen.next() == Some(table)
        }
    })
}

/// What Add Field or Calculate Field will change, named at the top: the dialog stays open while
/// Layers and the tables show something else.
fn field_target_label(app: &RustGisApp, ui: &mut egui::Ui) {
    if let Some(name) = app.dialogs.field_target_name(&app.session) {
        ui.label(egui::RichText::new(crate::i18n::shaped(name)).strong());
    }
}

/// The dialog's one-line box for a name, `label` above it. As the dialog opens the box takes the
/// focus with its text selected, so typing replaces the name (#5374).
fn name_box(app: &mut RustGisApp, ui: &mut egui::Ui, label: &str) {
    let label = ui.label(label);
    let edit = ui.add(egui::TextEdit::singleline(&mut app.dialogs.text).desired_width(f32::INFINITY)).labelled_by(label.id);
    focus_dialog_text(app, ui, edit.id, app.dialogs.text.chars().count());
}

/// [`focus_dialog_box`] for a one-line box that opens filled in: its `length` characters are
/// selected as the dialog opens, so typing replaces them.
pub(super) fn focus_dialog_text(app: &mut RustGisApp, ui: &egui::Ui, id: egui::Id, length: usize) {
    // A refused text keeps its cursor, to be corrected.
    if focus_dialog_box(app, ui, id) && app.dialogs.error.is_none() {
        let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(length))));
        state.store(ui.ctx(), id);
    }
}

/// Gives the dialog's box `id` the focus as the dialog opens, and again once what it holds is
/// refused (it is kept in [`Dialogs::dialog_box`] for that). True in a frame that asks for it.
fn focus_dialog_box(app: &mut RustGisApp, ui: &egui::Ui, id: egui::Id) -> bool {
    // Command Search opened in the same frame is over the dialog and keeps the focus.
    let ask = app.ui.command_search.is_none();
    let dialogs = &mut app.dialogs;
    dialogs.dialog_box = Some(id);
    if !dialogs.ask_focus {
        return false;
    }
    // Spent once the box is seen with the focus, not when it asks: on the frame of the click
    // that opened the dialog, a pane drawn later can read the box's response, and egui then
    // takes the focus off it. The box's own focus, not the window's: behind another window it
    // would never be seen.
    if ui.memory(|m| m.has_focus(id)) {
        dialogs.ask_focus = false;
        return false;
    }
    if ask {
        ui.memory_mut(|m| m.request_focus(id));
        ui.ctx().request_repaint();
    }
    ask
}

/// Save Project As in the browser, which has no save dialog: the file name to download the
/// project as. The browser decides where downloads go.
fn save_project(app: &mut RustGisApp, ui: &mut egui::Ui) -> bool {
    name_box(app, ui, tl!("File name"));
    let place = tl!("The project downloads as this file, to the folder your browser saves downloads in.");
    ui.label(egui::RichText::new(place).small().weak());
    buttons(app, ui, "Save", |app| {
        let file = app.dialogs.text.clone();
        app.save_download(&file)
    })
}

/// Whether Escape cancels the dialog `which` as its Cancel does (`chrome::shortcuts`). The ones
/// drawn by their own modules in [`show`] handle their own keys, or none.
pub(crate) fn escape_cancels(which: &str) -> bool {
    !matches!(which, "reloadData" | "publicationWizard" | "offlineConflicts")
}

/// The dialogs that rename something.
#[cfg(test)]
pub(crate) const RENAMES: [&str; 5] = ["renameLayer", "renameMap", "renameLayout", "renameGroup", "renameServiceGroup"];

/// Opens the Rename dialog `which` as the app does, making what it renames where the sample has
/// none; gives the name it offers. For tests.
#[cfg(test)]
pub(crate) fn open_rename_for_tests(app: &mut RustGisApp, which: &str) -> String {
    let group = match which {
        "renameLayout" => {
            app.run("layout.new", json!({"name": "Sheet"})).unwrap();
            None
        }
        "renameGroup" => {
            app.run("group.add", json!({"name": "Water", "layers": ["Rivers"]})).unwrap();
            app.session.map().groups.last().map(|g| (g.id, g.name.clone()))
        }
        "renameServiceGroup" => {
            let layer = app.session.map().layer_by_name("Rivers").unwrap().id;
            let child = rustgis_engine::map::ServiceChild { layer, collection: "rivers".into(), source_url: String::new() };
            let id = app.session.map_mut().add_service_group(rustgis_engine::map::ServiceGroup {
                id: 0,
                name: "Service".into(),
                url: String::new(),
                kind: "wms".into(),
                anonymous: false,
                expanded: true,
                children: vec![child],
            });
            Some((id, "Service".to_string()))
        }
        _ => None,
    };
    app.run("ui.dialog", json!({"name": which})).unwrap();
    // As the Layers pane's menus do.
    if let Some((id, name)) = group {
        app.dialogs.layer = id.to_string();
        app.dialogs.text = name;
    }
    app.dialogs.text.clone()
}

/// The name now of what [`open_rename_for_tests`] opened `which` on.
#[cfg(test)]
pub(crate) fn renamed_for_tests(app: &RustGisApp, which: &str) -> String {
    let (s, m) = (&app.session, app.session.map());
    match which {
        "renameMap" => m.name.clone(),
        "renameLayout" => s.project.layouts[s.active_layout.unwrap()].name.clone(),
        "renameGroup" => m.groups.last().unwrap().name.clone(),
        "renameServiceGroup" => m.service_groups.last().unwrap().name.clone(),
        _ => m.layer(s.active_layer.unwrap()).unwrap().name.clone(),
    }
}

/// Where Export Features puts a GeoPackage's table: (`share.exportLayer` mode, label shown).
pub const GPKG_MODES: &[(&str, &str)] =
    &[("newFile", "A new GeoPackage"), ("addTable", "A new table in a GeoPackage"), ("replaceTable", "A table replaced in a GeoPackage")];

/// Export Features' format that is no file: a table of a PostGIS database (`pg.exportLayer`), on
/// the desktop.
const POSTGIS: &str = "postgis";

/// What Export Features does with the PostGIS table: (`pg.exportLayer` `replace`, label shown).
#[cfg(not(target_arch = "wasm32"))]
const POSTGIS_MODES: [(bool, &str); 2] = [(false, "A new table in PostGIS"), (true, "A table replaced in PostGIS")];

/// The GeoParquet versions Export Features writes: (`share.exportLayer` `geoparquet`, label shown).
pub const GEOPARQUET_VERSIONS: &[(&str, &str)] =
    &[("1.1", "GeoParquet 1.1, read by more programs"), ("2.0", "GeoParquet 2.0, faster to read by area")];

/// The formats Export Features offers, in dialog order. Format names are not translated.
pub(crate) fn export_formats(web: bool) -> impl Iterator<Item = (&'static str, &'static str)> {
    use std::sync::LazyLock;

    static FORMATS: LazyLock<Vec<(u8, &'static str, &'static str, bool)>> = LazyLock::new(|| {
        let mut formats: Vec<_> = rustgis_engine::data::formats::FORMATS
            .iter()
            .filter_map(|format| {
                let write = format.write?;
                Some((write.dialog_order?, format.name, *format.extensions.first()?, write.web))
            })
            .collect();
        formats.sort_unstable_by_key(|(order, ..)| *order);
        formats
    });
    FORMATS.iter().filter(move |(_, _, _, downloadable)| !web || *downloadable).map(|(_, label, ext, _)| (*label, *ext))
}

/// The formats Export Table offers: [`export_formats`], less, for a table without geometry,
/// Shapefile and FlatGeobuf (which refuse it) and KML, KMZ and GPX (whose file would hold none
/// of its rows).
pub(crate) fn table_formats(web: bool, geometry: bool) -> impl Iterator<Item = (&'static str, &'static str)> {
    export_formats(web).filter(move |(_, e)| geometry || !matches!(*e, "shp" | "fgb" | "kml" | "kmz" | "gpx"))
}

/// Export Table's first row: the standalone table written, picked from the project's. One whose
/// contents are gone shows none, and is refused on export.
fn export_table_choice(app: &mut RustGisApp, ui: &mut egui::Ui) {
    let label = ui.label(tl!("Table"));
    let picked = app.dialogs.export_table;
    let is_picked = |t: &Table| picked == Some((t.id, t.instance_id()));
    let tables = &app.session.project.tables;
    let labels = numbered_labels(tables.iter().map(|t| (t.id, t.dataset.name.as_str())));
    let shown = tables.iter().zip(&labels).find(|(t, _)| is_picked(t)).map_or("", |(_, (_, label))| label);
    let mut chosen = None;
    egui::ComboBox::from_id_salt("export_table_choice")
        .selected_text(shown)
        .width(220.0)
        .show_ui(ui, |ui| {
            for (t, (_, label)) in tables.iter().zip(&labels) {
                if ui.selectable_label(is_picked(t), label).clicked() {
                    chosen = Some(t.id);
                }
            }
        })
        .response
        .labelled_by(label.id);
    if let Some(t) = chosen.and_then(|id| app.session.project.table(id)) {
        app.dialogs.pick_export_table(t);
    }
}

/// How a picker names each of `items` (its id and name; layers and tables may share one): its name,
/// and where names repeat, which of them it is, in the order given.
fn numbered_labels<'a>(items: impl Iterator<Item = (u32, &'a str)> + Clone) -> Vec<(u32, String)> {
    // How many have each name, and how many of those are numbered so far.
    let mut names: std::collections::HashMap<&str, (usize, usize)> = Default::default();
    for (_, name) in items.clone() {
        names.entry(name).or_default().0 += 1;
    }
    items
        .map(|(id, name)| {
            let (n, k) = names.entry(name).or_default();
            *k += 1;
            let label = if *n > 1 {
                crate::i18n::fmt("{name} ({k} of {n})", &[("name", name), ("k", &k.to_string()), ("n", &n.to_string())])
            } else {
                crate::i18n::shaped(name)
            };
            (id, label)
        })
        .collect()
}

/// Export Features' choice to write the selected features alone, with how many there are. It can
/// be ticked while there are some; ticked, it stays so when they are cleared, and the export says
/// that nothing is selected rather than writing every feature.
fn selected_only_choice(app: &mut RustGisApp, ui: &mut egui::Ui) {
    // The dialog's layer, not one with its id in another map.
    let layer = app.dialogs.export_layer.and_then(|(id, instance)| app.session.map().layer(id).filter(|l| l.instance_id() == instance));
    let selected = layer.map_or(0, |l| l.selected_count());
    ui.label("");
    ui.horizontal(|ui| {
        let enabled = selected > 0 || app.dialogs.selected_only;
        ui.add_enabled(enabled, egui::Checkbox::new(&mut app.dialogs.selected_only, tl!("Selected Features Only")));
        let count = crate::i18n::fmt("{n} selected", &[("n", &selected.to_string())]);
        ui.label(egui::RichText::new(count).small().weak());
    });
    ui.end_row();
}

/// Export Features (the active layer) and Export Table (`table`: a standalone table), in a format
/// picked here (a file's type isn't changed by the filter chosen in a save dialog, and the web
/// app has no save dialog).
fn export_data(app: &mut RustGisApp, ui: &mut egui::Ui, table: bool) -> bool {
    let web = app.services.download.is_some();
    egui::Grid::new("export_data").num_columns(2).spacing(vec2(10.0, 8.0)).show(ui, |ui| {
        if table {
            export_table_choice(app, ui);
        } else {
            ui.label(tl!("Layer"));
            ui.label(crate::i18n::shaped(&app.dialogs.layer));
        }
        ui.end_row();
        if !table {
            selected_only_choice(app, ui);
        }
        let geometry = !table
            || app
                .dialogs
                .export_table
                .and_then(|(id, _)| app.session.project.table(id))
                .is_some_and(|t| t.dataset.geometry_type != GeometryType::None);
        let formats = || table_formats(web, geometry);
        // Another table picked may not take the format chosen for the last one.
        if table && !formats().any(|(_, e)| e == app.dialogs.mode) {
            app.dialogs.mode = "csv";
        }
        let input_label = ui.label(tl!("Format"));
        let postgis = app.dialogs.mode == POSTGIS;
        let shown = export_formats(false).find(|(_, e)| *e == app.dialogs.mode).map(|(l, _)| l);
        let shown = shown.unwrap_or(if postgis { "PostGIS" } else { "GeoJSON" });
        egui::ComboBox::from_id_salt("export_format")
            .selected_text(shown)
            .width(220.0)
            // Every format in sight, PostGIS last.
            .height(400.0)
            .show_ui(ui, |ui| {
                for (label, ext) in formats() {
                    ui.selectable_value(&mut app.dialogs.mode, ext, label);
                }
                if !table && !web {
                    ui.selectable_value(&mut app.dialogs.mode, POSTGIS, "PostGIS");
                }
            })
            .response
            .labelled_by(input_label.id);
        ui.end_row();
        #[cfg(not(target_arch = "wasm32"))]
        if app.dialogs.mode == POSTGIS {
            postgis_table_choice(app, ui);
        }
        // A GeoPackage can take the layer as one more table (desktop only: the browser offers none).
        if app.dialogs.mode == "gpkg" && !web {
            let into_label = ui.label(tl!("Into"));
            let shown = GPKG_MODES.iter().find(|(m, _)| *m == app.dialogs.gpkg_mode).map_or(GPKG_MODES[0].1, |(_, l)| *l);
            egui::ComboBox::from_id_salt("export_gpkg_mode")
                .selected_text(tl!(shown))
                .width(220.0)
                .show_ui(ui, |ui| {
                    for (mode, label) in GPKG_MODES {
                        ui.selectable_value(&mut app.dialogs.gpkg_mode, *mode, tl!(*label));
                    }
                })
                .response
                .labelled_by(into_label.id);
            ui.end_row();
            if !matches!(app.dialogs.gpkg_mode, "" | "newFile") {
                // Export Table's first row is already labelled "Table".
                let table_label = ui.label(if table { tl!("Table name") } else { tl!("Table") });
                let name = ui.add(egui::TextEdit::singleline(&mut app.dialogs.text).desired_width(220.0)).labelled_by(table_label.id);
                // The dialog's box, so a refused export gives it the focus back, not the button.
                focus_dialog_box(app, ui, name.id);
                ui.end_row();
            }
        }
        if app.dialogs.mode == "parquet" && !table {
            let version_label = ui.label(tl!("Version"));
            let shown =
                GEOPARQUET_VERSIONS.iter().find(|(v, _)| *v == app.dialogs.geoparquet).map_or(GEOPARQUET_VERSIONS[0].1, |(_, l)| *l);
            egui::ComboBox::from_id_salt("export_geoparquet")
                .selected_text(tl!(shown))
                .width(220.0)
                .show_ui(ui, |ui| {
                    for (version, label) in GEOPARQUET_VERSIONS {
                        ui.selectable_value(&mut app.dialogs.geoparquet, *version, tl!(*label));
                    }
                })
                .response
                .labelled_by(version_label.id);
            ui.end_row();
            ui.label("");
            let mut reorder = app.dialogs.spatial_order.unwrap_or(app.dialogs.geoparquet == "2.0");
            if ui.checkbox(&mut reorder, tl!("Reorder rows by location, for faster reads by area")).changed() {
                app.dialogs.spatial_order = Some(reorder);
            }
            ui.end_row();
        }
    });
    if app.dialogs.mode == "shp" && web {
        ui.label(egui::RichText::new(tl!("The Shapefile's files download as one zip.")).small().weak());
    }
    let into_existing = app.dialogs.mode == "gpkg" && !web && !matches!(app.dialogs.gpkg_mode, "" | "newFile");
    if into_existing {
        ui.label(egui::RichText::new(tl!("Pick the GeoPackage next. Its other tables are kept.")).small().weak());
    }
    #[cfg(not(target_arch = "wasm32"))]
    if app.dialogs.mode == POSTGIS {
        if app.dialogs.pg_replace {
            let what = tl!("A table of that name is dropped first, if it holds a geometry column. Undo doesn't bring it back.");
            ui.label(egui::RichText::new(what).small().weak());
        }
        postgis_connected(app, ui);
        return buttons_enabled(app, ui, "Export", !app.dialogs.export_picking, export_to_postgis);
    }
    let mut started = false;
    let mut submitted = false;
    let clicked = buttons_enabled(app, ui, if web { "Download" } else { "Export…" }, !app.dialogs.export_picking, |app| {
        submitted = true;
        app.dialogs.error = None;
        let mut p = json!({"format": app.dialogs.mode});
        let (command, key, target) = if table {
            ("ui.exportTable", "table", app.dialogs.export_table)
        } else {
            ("ui.exportLayer", "layer", app.dialogs.export_layer)
        };
        if let Some((id, instance)) = target {
            p[key] = json!(id);
            p["instance"] = json!(instance);
        }
        if !table && app.dialogs.selected_only {
            p["selectedOnly"] = json!(true);
        }
        if into_existing {
            p["mode"] = json!(app.dialogs.gpkg_mode);
            p["tableName"] = json!(app.dialogs.text);
        }
        if app.dialogs.mode == "parquet" && !table && !app.dialogs.geoparquet.is_empty() {
            p["geoparquet"] = json!(app.dialogs.geoparquet);
            if let Some(reorder) = app.dialogs.spatial_order {
                p["spatialOrder"] = json!(reorder);
            }
        }
        let result = app.run(command, p)?;
        started = web || !result.is_null();
        Ok(())
    });
    clicked && (started || !submitted)
}

/// Export Features' rows for a PostGIS table: whether it is new, its schema and name, and, while
/// no database is connected, the connection to make.
#[cfg(not(target_arch = "wasm32"))]
fn postgis_table_choice(app: &mut RustGisApp, ui: &mut egui::Ui) {
    let into_label = ui.label(tl!("Into"));
    let shown = if app.dialogs.pg_replace { POSTGIS_MODES[1].1 } else { POSTGIS_MODES[0].1 };
    egui::ComboBox::from_id_salt("export_postgis_mode")
        .selected_text(tl!(shown))
        .width(220.0)
        .show_ui(ui, |ui| {
            for (replace, label) in POSTGIS_MODES {
                ui.selectable_value(&mut app.dialogs.pg_replace, replace, tl!(label));
            }
        })
        .response
        .labelled_by(into_label.id);
    ui.end_row();
    let schema_label = ui.label(tl!("Schema"));
    ui.add(egui::TextEdit::singleline(&mut app.dialogs.c).desired_width(220.0)).labelled_by(schema_label.id);
    ui.end_row();
    let table_label = ui.label(tl!("Table"));
    let name = ui.add(egui::TextEdit::singleline(&mut app.dialogs.d).desired_width(220.0)).labelled_by(table_label.id);
    focus_dialog_box(app, ui, name.id);
    ui.end_row();
    if app.session.postgis.is_some() {
        return;
    }
    let connections = crate::sourcespane::connections_snapshot(app);
    let kinds = &["postgres"];
    if connections.iter().any(|c| kinds.contains(&c.kind.as_str())) {
        ui.label(tl!("Saved connection"));
        let current = crate::connectionui::picked(&connections, app.dialogs.connection.as_deref(), &app.dialogs.a);
        let picked = crate::connectionui::picker_combo(ui, "export_postgis_saved", &connections, kinds, current);
        ui.end_row();
        if let Some(c) = picked {
            app.dialogs.a.clone_from(&c.address);
            app.dialogs.b.clear();
            app.dialogs.error = crate::connectionui::log_in_to_database(app, &c).err();
            app.dialogs.connection = Some(c.id);
        }
    }
    let input_label = ui.label(tl!("Connection"));
    ui.add(egui::TextEdit::singleline(&mut app.dialogs.a).hint_text("host=localhost dbname=gis user=postgres").desired_width(280.0))
        .labelled_by(input_label.id);
    ui.end_row();
    let input_label = ui.label(tl!("Password"));
    let password = egui::TextEdit::singleline(&mut app.dialogs.b).password(true).hint_text(tl!("none, or from PGPASSWORD"));
    ui.add(password.desired_width(280.0)).labelled_by(input_label.id);
    ui.end_row();
}

/// The database `pg.connect` connected to, which PostGIS layers are saved and exported to until
/// RustGIS closes, and Disconnect.
#[cfg(not(target_arch = "wasm32"))]
fn postgis_connected(app: &mut RustGisApp, ui: &mut egui::Ui) {
    let Some(dsn) = app.session.postgis.clone() else { return };
    ui.horizontal(|ui| {
        let short = rustgis_engine::data::source::duckdb::Database::Postgres(dsn).short();
        ui.label(egui::RichText::new(crate::i18n::fmt("Connected for editing: {db}", &[("db", &short)])).weak());
        if ui
            .button(tl!("Disconnect"))
            .on_hover_text(tl!("Close the connection that PostGIS layers loaded for editing save through."))
            .clicked()
            && let Err(e) = app.run("pg.disconnect", Value::Null)
        {
            app.dialogs.error = Some(e);
        }
    });
}

/// The `pg.exportLayer` Export Features asks for, of the layer it was opened on.
#[cfg(not(target_arch = "wasm32"))]
fn postgis_export(app: &RustGisApp) -> Result<Value, String> {
    let target = app.dialogs.export_layer.map_or(Value::Null, |(id, instance)| json!({"layer": id, "instance": instance}));
    let id = app.export_target(&target)?;
    let d = &app.dialogs;
    let p = json!({"layer": id, "table": d.d.trim(), "schema": d.c.trim(), "replace": d.pg_replace, "selectedOnly": d.selected_only});
    // An empty schema isn't taken for "public": the table there could be the one replaced.
    if d.c.trim().is_empty() {
        return Err(tl!("Give the schema of the table").to_string());
    }
    if d.d.trim().is_empty() {
        return Err(tl!("Give the table a name").to_string());
    }
    for (what, name) in [("schema", d.c.trim()), ("table", d.d.trim())] {
        rustgis_engine::data::source::postgis::check_name(what, name).map_err(|e| e.to_string())?;
    }
    if let Some(l) = app.session.map().layer(id) {
        rustgis_engine::cmd::share::selected_only(&p, l)?;
    }
    Ok(p)
}

/// Export Features to a PostGIS table: connects first when no database is connected
/// (`pg.connect`), then writes the layer on a thread of its own (`pg.exportLayer`). A layer that is
/// gone, an empty box, a name PostgreSQL wouldn't take and an empty selection are said before a
/// connection is made.
#[cfg(not(target_arch = "wasm32"))]
fn export_to_postgis(app: &mut RustGisApp) -> Result<(), String> {
    app.dialogs.error = None;
    let p = postgis_export(app)?;
    crate::exportjob::idle(app)?;
    if app.session.postgis.is_none() {
        let address = app.dialogs.a.trim();
        if address.is_empty() {
            return Err(tl!("Give the connection of a PostGIS database").to_string());
        }
        // On the UI thread, as Add From Database connects: the session keeps the connection, and the
        // wait for a server that can't be reached ends by itself (`CONNECT_TIMEOUT`).
        app.run("pg.connect", json!({"connection": address, "password": app.dialogs.b}))?;
        // The password is the session's to keep, not the dialog's.
        app.dialogs.b.clear();
    }
    app.run("pg.exportLayer", p).map(|_| ())
}

/// Add Delimited Text's separators: (code, name).
const SEPARATORS: [(&str, &str); 5] = [("auto", "Automatic"), (",", "Comma"), (";", "Semicolon"), ("\t", "Tab"), ("|", "Pipe")];

/// Opens Add Delimited Text for a file picked: its columns, with the ones found by name picked.
pub fn open_csv(app: &mut RustGisApp, name: &str, source: CsvSource) -> Result<Value, String> {
    app.run("ui.dialog", json!({"name": "addCsv"}))?;
    let file = CsvFile { name: name.to_string(), source };
    app.dialogs.mode = "auto";
    app.dialogs.csv_picked = false;
    let found = csv_columns(&file, "auto", &app.dialogs.text);
    show_columns(&mut app.dialogs, found);
    app.dialogs.csv = Some(file);
    Ok(Value::Null)
}

/// Opens Import DXF for a drawing picked: its coordinate system (the map's, to start with) and
/// whether its blocks (图块) are drawn. A drawing picked while another waits opens after it, so
/// neither is lost.
pub fn open_dxf(app: &mut RustGisApp, name: &str, source: DxfSource) -> Result<Value, String> {
    open_dxf_in_drop(app, name, source, None)
}

pub(crate) fn open_dxf_in_drop(
    app: &mut RustGisApp,
    name: &str,
    source: DxfSource,
    group: Option<crate::layerchooser::DropGroup>,
) -> Result<Value, String> {
    let file = DxfFile { name: name.to_string(), source, group };
    if app.dialogs.open == Some("addDxf") && app.dialogs.dxf.is_some() {
        app.ui.dxf_waiting.push_back(file);
        return Ok(Value::Null);
    }
    app.run("ui.dialog", json!({"name": "addDxf"}))?;
    app.dialogs.dxf = Some(file);
    Ok(Value::Null)
}

/// Opens Import DXF for a drawing on disk (a drop, Add Data, the Browser pane, `ui.addFile`).
pub fn open_dxf_path(app: &mut RustGisApp, path: &str) -> Result<Value, String> {
    open_dxf(app, path, DxfSource::Path(path.to_string()))
}

pub(crate) struct PointRead {
    destination: Option<(u32, u64, String)>,
    done: crate::Slot<crate::Landed>,
    opened: u64,
    map: u64,
    fields: [String; 4],
}
/// Follow even while the dialog is hidden; reopening replaces the ticket with the dialog.
pub(crate) fn follow_point(app: &mut RustGisApp) {
    let result = app.dialogs.point_read.as_ref().and_then(|r| r.done.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take());
    let Some(result) = result else {
        return;
    };
    let Some(read) = app.dialogs.point_read.take() else {
        return;
    };
    if app.session.opened != read.opened
        || app.session.map().instance_id() != read.map
        || app.dialogs.open != Some("createPointXY")
        || read.fields != [app.dialogs.a.clone(), app.dialogs.b.clone(), app.dialogs.c.clone(), app.dialogs.text.clone()]
    {
        return;
    }
    match result {
        crate::Landed::Ran(Ok(_)) => {
            app.dialogs.a.clear();
            app.dialogs.b.clear();
            app.dialogs.text.clear();
            app.dialogs.error = None;
            app.dialogs.point_focus = true;
        }
        crate::Landed::Ran(Err(e)) | crate::Landed::NotRun(e) => app.dialogs.error = Some(e),
    }
}
/// A repeat-use form: queued reads retain input until their edit actually succeeds.
fn create_point_xy(app: &mut RustGisApp, ui: &mut egui::Ui) {
    follow_point(app);
    let waiting = app.dialogs.point_read.is_some();
    if waiting {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(tl!("Saving point… Coordinates kept until the edit finishes."));
        });
    }
    ui.add_enabled_ui(!waiting, |ui| create_point_xy_body(app, ui, waiting));
}
fn create_point_xy_body(app: &mut RustGisApp, ui: &mut egui::Ui, waiting: bool) {
    let target = app
        .session
        .active_layer
        .and_then(|id| app.session.map().layer(id))
        .filter(|l| rustgis_engine::cmd::edit::accepts_coordinate_point(l));
    let target = match &app.dialogs.point_read {
        Some(read) => read.destination.as_ref().map(|(id, instance, name)| {
            app.session.map().layer(*id).filter(|l| l.instance_id() == *instance).map_or_else(|| name.clone(), |l| l.name.clone())
        }),
        None => target.map(|l| l.name.clone()),
    }
    .unwrap_or_else(|| tl!("New Points layer").into());
    ui.label(i18n::fmt("Add to: {layer}", &[("layer", &target)]));
    if !waiting && app.session.active_layer.and_then(|id| app.session.map().layer(id)).is_some_and(|l| l.dataset.windowed) {
        ui.label(tl!("The selected layer is read in place. Points will go into a new layer instead."));
    }
    if !app.session.map().editing.settings.enabled {
        ui.label(tl!("Turn editing on to add points."));
        if ui.button(tl!("Enable Editing")).clicked()
            && let Err(e) = app.run("edit.enable", json!({"on":true}))
        {
            app.dialogs.error = Some(e);
        }
    }
    ui.label(tl!("Coordinates use the system below, independently of the map. A new Points layer is saved in the project."));
    // Status hints disappear after fallback/Enable Editing; field identities must not shift.
    let label = ui.label(tl!("X / Longitude"));
    let x = ui
        .add(egui::TextEdit::singleline(&mut app.dialogs.a).id(egui::Id::unique(("createPointXY", "x"))).desired_width(f32::INFINITY))
        .labelled_by(label.id);
    let label = ui.label(tl!("Y / Latitude"));
    ui.add(egui::TextEdit::singleline(&mut app.dialogs.b).id(egui::Id::unique(("createPointXY", "y"))).desired_width(f32::INFINITY))
        .labelled_by(label.id);
    let label = ui.label(tl!("Coordinate system (blank: longitude/latitude)"));
    ui.add(
        egui::TextEdit::singleline(&mut app.dialogs.c)
            .id(egui::Id::unique(("createPointXY", "crs")))
            .hint_text("EPSG:3857")
            .desired_width(f32::INFINITY),
    )
    .labelled_by(label.id);
    let label = ui.label(tl!("Name (optional)"));
    ui.add(egui::TextEdit::singleline(&mut app.dialogs.text).id(egui::Id::unique(("createPointXY", "name"))).desired_width(f32::INFINITY))
        .labelled_by(label.id);
    ui.label(egui::RichText::new(tl!("Name uses a text field named name. Leave it blank if the selected layer has no such field.")).weak());
    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift) && enter_is_the_dialogs(ui);
    let t = Tokens::get(ui.ctx());
    let (add, close) = ui
        .horizontal(|ui| {
            let add = crate::widgets::dialog_button(ui, tl!("Add Point"), Some(t.accent), vec2(110.0, 28.0)).clicked();
            let close = crate::widgets::dialog_button(ui, tl!("Close"), None, vec2(110.0, 28.0)).clicked();
            (add, close)
        })
        .inner;
    if app.dialogs.point_focus {
        app.dialogs.point_focus = false;
        x.request_focus();
    }
    if !waiting && (add || enter) {
        let crs = app.dialogs.c.trim();
        let mut p = json!({"x":app.dialogs.a.trim(), "y":app.dialogs.b.trim(), "name":app.dialogs.text.trim()});
        if !crs.is_empty() {
            p["crs"] = json!(crs);
        }
        let done = crate::Slot::default();
        app.dialogs.point_read = Some(PointRead {
            destination: app
                .session
                .active_layer
                .and_then(|id| app.session.map().layer(id))
                .filter(|l| rustgis_engine::cmd::edit::accepts_coordinate_point(l))
                .map(|l| (l.id, l.instance_id(), l.name.clone())),
            done: done.clone(),
            opened: app.session.opened,
            map: app.session.map().instance_id(),
            fields: [app.dialogs.a.clone(), app.dialogs.b.clone(), app.dialogs.c.clone(), app.dialogs.text.clone()],
        });
        if let Err(error) = app.run_surface_edit_by_user("edit.addPoint", p, done) {
            app.dialogs.error = Some(error);
        }
        follow_point(app);
        if app.dialogs.point_focus {
            app.dialogs.point_focus = false;
            x.request_focus();
        }
    }
    if close {
        app.dialogs.open = None;
    }
}

/// The systems Go To XY offers, as (what `map.goToXY` takes as `crs`, its label): degrees; on a
/// flat map of the Earth, the map's own; and each layer read in a projected system, by name (at
/// most [`XY_LAYER_SYSTEMS`], the first of each system). Also how many more systems the layers
/// have that the list leaves out, for the list to say.
fn xy_systems(map: &rustgis_engine::map::Map) -> (Vec<(String, String)>, usize) {
    let mut v = vec![(String::new(), tl!("Degrees (longitude, latitude)").to_string())];
    if map.body().is_earth() && !map.projection.is_globe() {
        v.push(("map".into(), crate::i18n::fmt("The map's system ({system})", &[("system", &map.projection.label())])));
        let (mut seen, mut left_out) = (Vec::new(), Vec::new());
        for l in &map.layers {
            // A layer named `map` would be taken for the map's own system, and one whose name another
            // layer has first would be taken for that one.
            // By the name as `map.goToXY` reads it, trimmed (a layer named " map " is the map's).
            let found_by_name = map.layer_by_name(l.name.trim()).is_some_and(|f| f.id == l.id);
            // Only a system of the Earth counted east, then north: X and Y are an easting and a
            // northing, and another body's projection names no place on the Earth's map.
            let Some(crs) = rustgis_engine::cmd::navigate::layer_coordinates_system(l).filter(|c| {
                !c.is_geographic()
                    && !c.is_planetary()
                    && c.axis_directions() == [(1.0, 0.0), (0.0, 1.0)]
                    && !l.name.trim().eq_ignore_ascii_case("map")
                    && found_by_name
            }) else {
                continue;
            };
            if seen.contains(&crs) || left_out.contains(&crs) {
                continue;
            }
            if seen.len() >= XY_LAYER_SYSTEMS {
                left_out.push(crs);
                continue;
            }
            seen.push(crs);
            v.push((
                l.name.clone(),
                crate::i18n::fmt("Layer {layer} ({system})", &[("layer", &l.name), ("system", &short(&crs.definition_text()))]),
            ));
        }
        return (v, left_out.len());
    }
    (v, 0)
}

/// The most layers' systems Go To XY's list offers, so a project of many doesn't make it a long
/// scroll; the others are said under it, and still taken by a layer's name in `map.goToXY`.
const XY_LAYER_SYSTEMS: usize = 20;

/// The system a Go To XY entry (`id`, as [`xy_systems`] lists it) names now: degrees, the map's
/// projection, or the system a layer was read in, by its definition (not the list's wording,
/// which a change of language rewrites).
fn xy_key(map: &rustgis_engine::map::Map, id: &str) -> String {
    match id {
        "" => String::new(),
        "map" => format!("map {}", map.projection.code()),
        layer => map
            .layer_by_name(layer.trim())
            .and_then(rustgis_engine::cmd::navigate::layer_coordinates_system)
            .map(|c| format!("layer {}", c.definition_text()))
            .unwrap_or_default(),
    }
}

/// `text` cut to 60 characters, with an ellipsis when cut (a PROJ definition in a list).
fn short(text: &str) -> String {
    if text.chars().nth(60).is_some() { format!("{}…", text.chars().take(59).collect::<String>()) } else { text.to_string() }
}

/// The map's center in a Go To XY system (see [`xy_systems`]), as the X and Y boxes show it: degrees
/// to four decimals, else to two.
fn center_in(map: &rustgis_engine::map::Map, system: &str) -> Option<[String; 2]> {
    let c = map.center_lonlat();
    let c = rustgis_engine::geom::Coord::new(crate::mapmenu::wrap_lon(c.x), c.y);
    let at = match system {
        "" => return Some([format!("{:.4}", c.x), format!("{:.4}", c.y)]),
        "map" => map.flat().forward(c)?,
        layer => {
            rustgis_engine::cmd::navigate::layer_coordinates_system(map.layer_by_name(layer.trim())?)?.transformer().ok()?.from_lonlat(c)?
        }
    };
    at.is_finite().then(|| [format!("{:.2}", at.x), format!("{:.2}", at.y)])
}

/// The current map's coordinate system, as a DXF import can be given it: Web Mercator and the
/// globe as their EPSG codes; another flat projection as its EPSG code or, for a preset, what the
/// map projects with, which is the map's exactly (a definition `Crs::parse` reads).
fn map_crs(p: &rustgis_engine::map::Projection) -> String {
    use rustgis_engine::map::Projection;
    match p {
        Projection::WebMercator => "EPSG:3857".into(),
        Projection::Globe => "EPSG:4326".into(),
        Projection::Engineering => "ENGINEERING".into(),
        Projection::Custom(code) => {
            let up = code.trim().to_ascii_uppercase();
            if up.starts_with("EPSG:") {
                up
            } else {
                rustgis_engine::map::projection::lookup(code).map(|(def, _)| def).unwrap_or_else(|_| code.trim().to_string())
            }
        }
    }
}

/// Import DXF, for the drawing picked: the coordinate system its coordinates are in (blank keeps
/// them as they are) and whether its blocks (图块) are drawn.
fn add_dxf(app: &mut RustGisApp, ui: &mut egui::Ui) -> bool {
    let Some(name) = app.dialogs.dxf.as_ref().map(|f| f.name.clone()) else {
        // Opened without a file (`ui.dialog`): the file first.
        ui.label(tl!("Choose a DXF drawing, then set its coordinate system and whether its blocks are drawn."));
        let close = buttons(app, ui, "Choose File…", |app| app.run("ui.addDxf", Value::Null).map(|_| ()));
        return close && app.dialogs.dxf.is_none();
    };
    let shown = std::path::Path::new(&name).file_name().and_then(|n| n.to_str()).unwrap_or(&name).to_string();
    ui.label(egui::RichText::new(shown).strong());
    ui.label(
        egui::RichText::new(tl!(
            "A drawing never says its coordinate system: its coordinates are read in this one. Leave it blank to keep them as they are."
        ))
        .weak(),
    );
    egui::Grid::new("dxf").num_columns(2).spacing(vec2(10.0, 8.0)).show(ui, |ui| {
        let input_label = ui.label(tl!("Coordinate system"));
        let recent = app.ui.recent_crs.clone();
        let favorites = app.ui.favorite_crs.clone();
        let (response, _) = crate::crspicker::crs_box(
            ui,
            "dxf",
            &mut app.dialogs.text,
            &recent,
            &favorites,
            crate::crspicker::Offer::All,
            260.0,
            "EPSG:3857",
            &Tokens::get(ui.ctx()),
        );
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, tl!("Coordinate system")));
        response.labelled_by(input_label.id);
        ui.end_row();
    });
    ui.add_space(4.0);
    ui.checkbox(&mut app.dialogs.flag, tl!("Import block contents"));
    buttons(app, ui, "Add", |app| {
        let mut p = json!({"blocks": app.dialogs.flag});
        if !app.dialogs.text.trim().is_empty() {
            p["crs"] = json!(app.dialogs.text.trim());
        }
        let crs = app.dialogs.text.trim().to_string();
        let file = app.dialogs.dxf.take().ok_or("choose a file first")?;
        let r = match &file.source {
            DxfSource::Path(path) => {
                p["path"] = json!(path);
                crate::layerchooser::add_grouped(app, p, file.group)
            }
            DxfSource::Bytes(bytes) => app.import_dxf_bytes(&file.name, bytes, p),
        };
        // Kept for another try; a system is remembered once its import has started.
        if r.is_err() {
            app.dialogs.dxf = Some(file);
        } else {
            app.remember_crs_if_listed(&crs);
        }
        r.map(|_| ())
    })
}

/// Adds a file on disk, read as Add Data reads a file (on a thread of its own when the desktop
/// app reads it so, [`crate::readjob`]).
fn add_data_file(app: &mut RustGisApp, p: Value) -> Result<Value, String> {
    crate::layerchooser::add(app, p)
}

/// Adds a drawing on disk, read as Add Data reads a file (on a thread of its own when the desktop
/// app reads it so, [`crate::readjob`]).
pub(crate) fn add_dxf_file(app: &mut RustGisApp, p: Value) -> Result<Value, String> {
    add_data_file(app, p)
}

/// The columns of a file picked for Add Delimited Text, split at `separator` (a code of
/// [`SEPARATORS`]), respecting the coordinate system entered in the dialog.
fn csv_columns(file: &CsvFile, separator: &str, crs: &str) -> Result<Value, String> {
    let mut p = if separator == "auto" { json!({}) } else { json!({"delimiter": separator}) };
    if !crs.trim().is_empty() {
        p["crs"] = json!(crs.trim());
    }
    match &file.source {
        CsvSource::Path(path) => rustgis_engine::cmd::layer::columns_in_file(path, &p),
        CsvSource::Bytes(bytes) => rustgis_engine::cmd::layer::columns_of(&file.name, bytes, &p),
    }
}

/// Puts the columns read (`info.fileColumns`' answer) in the dialog. When the user has not made
/// explicit column picks (`!d.csv_picked`), the suggestions are filled in (or cleared on error);
/// explicit picks (`d.csv_picked`) survive both failed column reads (such as an invalid or partial
/// CRS) and separator changes so Add never silently falls back to automatic columns.
fn show_columns(d: &mut Dialogs, found: Result<Value, String>) {
    let text = |v: &Value| v.as_str().unwrap_or("").to_string();
    match found {
        Ok(v) => {
            d.list = v["columns"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
            if !d.csv_picked {
                (d.a, d.b, d.c) = (text(&v["x"]), text(&v["y"]), text(&v["wkt"]));
            }
            if let Some((code, _)) = SEPARATORS.iter().find(|(c, _)| v["delimiter"].as_str() == Some(*c)) {
                d.mode = *code;
            }
            d.error = None;
        }
        Err(e) => {
            d.list.clear();
            if !d.csv_picked {
                (d.a, d.b, d.c) = (String::new(), String::new(), String::new());
            }
            d.error = Some(e);
        }
    }
}

/// Add Delimited Text, for the file picked: which of its columns hold the coordinates (or WKT
/// geometry), their coordinate system and the separator.
fn add_csv(app: &mut RustGisApp, ui: &mut egui::Ui) -> bool {
    let Some(name) = app.dialogs.csv.as_ref().map(|f| f.name.clone()) else {
        // Opened without a file (`ui.dialog`): the file first.
        ui.label(tl!("Choose a delimited text file or a spreadsheet, then pick its columns."));
        let close = buttons(app, ui, "Choose File…", |app| app.run("ui.addDelimited", Value::Null).map(|_| ()));
        // On the desktop the dialog is open again, for the file picked.
        return close && app.dialogs.csv.is_none();
    };
    let sheet = rustgis_engine::data::sheets::is_sheet_name(&name);
    let shown = std::path::Path::new(&name).file_name().and_then(|n| n.to_str()).unwrap_or(&name).to_string();
    ui.label(egui::RichText::new(shown).strong());
    ui.label(
        egui::RichText::new(tl!(
            "Automatic chooses columns using the whole file. Open a list to see the preview suggestions or choose columns yourself."
        ))
        .weak(),
    );
    let mut reread = false;
    let mut crs_committed = false;
    let mut crs_enter = false;
    egui::Grid::new("csv").num_columns(2).spacing(vec2(10.0, 8.0)).show(ui, |ui| {
        let columns = app.dialogs.list.clone();
        for (i, label) in ["X column", "Y column", "WKT column"].into_iter().enumerate() {
            let input_label = ui.label(tl!(label));
            let d = &mut app.dialogs;
            let v = match i {
                0 => &mut d.a,
                1 => &mut d.b,
                _ => &mut d.c,
            };
            let before = v.clone();
            let selected = if !d.csv_picked {
                tl!("Automatic").to_string()
            } else if v.is_empty() {
                tl!("None").to_string()
            } else {
                v.clone()
            };
            let mut chose_auto = false;
            let menu = egui::ComboBox::from_id_salt(("csv_column", i)).selected_text(selected).width(240.0).show_ui(ui, |ui| {
                let mut picked = false;
                if ui.selectable_label(!d.csv_picked, tl!("Automatic")).clicked() {
                    chose_auto = true;
                }
                picked |= ui.selectable_label(d.csv_picked && v.is_empty(), tl!("None")).clicked();
                if picked {
                    v.clear();
                }
                for c in &columns {
                    if ui.selectable_label(d.csv_picked && *v == *c, c.as_str()).clicked() {
                        *v = c.clone();
                        picked = true;
                    }
                }
                picked
            });
            menu.response.labelled_by(input_label.id);
            if chose_auto {
                d.csv_picked = false;
                reread = true;
            } else if menu.inner.unwrap_or(false) {
                // Selecting any explicit entry (including None or a suggested column) pins it.
                d.csv_picked = true;
                // x/y columns or a WKT column, not both.
                if *v != before && !v.is_empty() {
                    if i == 2 {
                        (d.a, d.b) = (String::new(), String::new());
                    } else {
                        d.c.clear();
                    }
                }
            }
            ui.end_row();
        }
        let input_label = ui.label(tl!("Coordinate system"));
        let recent = app.ui.recent_crs.clone();
        let favorites = app.ui.favorite_crs.clone();
        let (response, taken) = crate::crspicker::crs_box(
            ui,
            "csv",
            &mut app.dialogs.text,
            &recent,
            &favorites,
            crate::crspicker::Offer::All,
            240.0,
            "EPSG:4326",
            &Tokens::get(ui.ctx()),
        );
        let response = response.labelled_by(input_label.id);
        // Pressing Enter in the coordinate-system box commits the CRS edit without running Add.
        crs_enter = (response.has_focus() || response.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Enter));
        app.dialogs.csv_crs_dirty |= response.changed() || taken;
        if (response.lost_focus() || taken) && app.dialogs.csv_crs_dirty {
            app.dialogs.csv_crs_dirty = false;
            crs_committed = true;
        }
        ui.end_row();
        // A sheet has no separator.
        if !sheet {
            let input_label = ui.label(tl!("Separator"));
            let before = app.dialogs.mode;
            let shown = SEPARATORS.iter().find(|(c, _)| *c == app.dialogs.mode).map(|(_, l)| tl!(*l).to_string()).unwrap_or_default();
            egui::ComboBox::from_id_salt("csv_sep")
                .selected_text(shown)
                .width(240.0)
                .show_ui(ui, |ui| {
                    for (code, label) in SEPARATORS {
                        ui.selectable_value(&mut app.dialogs.mode, code, tl!(label));
                    }
                })
                .response
                .labelled_by(input_label.id);
            reread |= app.dialogs.mode != before;
            ui.end_row();
        }
    });
    // Only untouched defaults follow a committed CRS edit; explicit picks survive failed reads
    // and separator changes so Add never silently falls back to automatic columns.
    let crs = app.dialogs.text.trim();
    if (reread || (crs_committed && !app.dialogs.csv_picked))
        && let Some(file) = &app.dialogs.csv
    {
        let found = csv_columns(file, app.dialogs.mode, crs);
        show_columns(&mut app.dialogs, found);
    }
    buttons_with_enter(app, ui, "Add", true, !crs_enter, |app| {
        let mut p = json!({});
        if app.dialogs.csv_picked {
            for (key, v) in [("x", &app.dialogs.a), ("y", &app.dialogs.b), ("wkt", &app.dialogs.c)] {
                if !v.trim().is_empty() {
                    p[key] = json!(v.trim());
                }
            }
        }
        if !app.dialogs.text.trim().is_empty() {
            p["crs"] = json!(app.dialogs.text.trim());
        }
        if app.dialogs.mode != "auto" && !sheet {
            p["delimiter"] = json!(app.dialogs.mode);
        }
        let file = app.dialogs.csv.take().ok_or("choose a file first")?;
        match &file.source {
            CsvSource::Path(path) => {
                p["path"] = json!(path);
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let retry = CsvRetry {
                        opened: app.dialogs.opened,
                        file: file.clone(),
                        a: app.dialogs.a.clone(),
                        b: app.dialogs.b.clone(),
                        c: app.dialogs.c.clone(),
                        text: app.dialogs.text.clone(),
                        mode: app.dialogs.mode,
                        list: app.dialogs.list.clone(),
                        csv_picked: app.dialogs.csv_picked,
                    };
                    let r = crate::readjob::run_delimited_text(app, p, retry);
                    if r.is_err() {
                        app.dialogs.csv = Some(file);
                    }
                    r.map(|_| ())
                }
                #[cfg(target_arch = "wasm32")]
                {
                    let r = add_data_file(app, p);
                    if r.is_err() {
                        app.dialogs.csv = Some(file);
                    } else {
                        let crs = app.dialogs.text.trim().to_string();
                        app.remember_crs_if_listed(&crs);
                    }
                    r.map(|_| ())
                }
            }
            CsvSource::Bytes(bytes) => {
                let r = app.open_bytes_with(&file.name, bytes, Some(p));
                if r.is_err() {
                    app.dialogs.csv = Some(file);
                } else {
                    let crs = app.dialogs.text.trim().to_string();
                    app.remember_crs_if_listed(&crs);
                }
                r.map(|_| ())
            }
        }
    })
}

/// Add From Service connects to a directory's folder or service (or back to one): the way back
/// becomes `way` once connected, and stays `before` when connecting fails.
fn go_to(app: &mut RustGisApp, url: &str, kind: &str, way: Vec<(String, &'static str)>, before: Vec<(String, &'static str)>) {
    app.dialogs.info = None;
    let connection = app.ui.service.as_ref().and_then(|source| source.connection.clone());
    match app.run("ui.addService", json!({"url": url, "type": kind, "connection": connection})) {
        Ok(_) => app.ui.service_browse.back = way,
        Err(e) => {
            app.ui.service_browse.back = before;
            app.dialogs.error = Some(e);
        }
    }
}

/// How many of a service's layers Add From Service lists.
const SHOWN_LAYERS: usize = 500;

/// How long typing pauses before Add From Service searches all of a listing that stops short:
/// reading the documents again takes a moment for a large one (IBGE's WFS, 12 MB), so not on
/// every key (#1577).
pub(crate) const SEARCH_PAUSE: web_time::Duration = web_time::Duration::from_millis(300);

/// A filter's words as `service.layers` takes them: lower case, one space apart.
fn filter_key(filter: &str) -> String {
    filter.split_whitespace().map(str::to_lowercase).collect::<Vec<_>>().join(" ")
}

/// The search of all of a service's layers with the filter, when its listing stops short of them
/// (`listedNote`) and typing has paused for [`SEARCH_PAUSE`]: `service.layers` again on the
/// documents the dialog keeps, with `filter`, so nothing is downloaded. A listing that holds them
/// all is filtered in the dialog, as before. Gives how long until a search is due, to draw again
/// then. On the desktop, admitted read-ahead binds the saved login here and parses off the
/// frame, as for document arrivals (`poll_service`). The result retains its original filter;
/// continued typing cannot replace a newer filter's rows with an earlier search.
fn search_all(app: &mut RustGisApp) -> Option<web_time::Duration> {
    let conn = app.ui.service.as_mut()?;
    let key = filter_key(&app.ui.service_browse.filter);
    let short = conn.listing.as_ref().is_some_and(|v| v.get("listedNote").is_some());
    if !short || key.is_empty() || conn.pending.is_some() || conn.search.as_ref().is_some_and(|s| s.filter == key) {
        return None;
    }
    let now = web_time::Instant::now();
    match &conn.typed {
        Some((typed, at)) if *typed == key => {
            let waited = now.duration_since(*at);
            if waited < SEARCH_PAUSE {
                return Some(SEARCH_PAUSE - waited);
            }
        }
        _ => {
            conn.typed = Some((key, now));
            return Some(SEARCH_PAUSE);
        }
    }
    let mut p = json!({"url": conn.url, "text": conn.text, "documents": conn.documents, "filter": key});
    if conn.kind != "auto" {
        p["type"] = json!(conn.kind);
    }
    if let Some(connection) = &conn.connection {
        p["connection"] = json!(connection);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if app.reads_off_frame {
        match crate::serviceui::ListingRead::start(&mut app.session, &p) {
            Ok(reading) => {
                conn.reading = Some(reading);
                conn.pending = Some(conn.url.clone());
            }
            Err(error) => conn.search = Some(crate::ServiceSearch { filter: key, listing: Err(error) }),
        }
        return None;
    }
    // Not `app.run`: an error belongs in the dialog, as the listing's does.
    let listing = app.session.run("service.layers", &p);
    conn.search = Some(crate::ServiceSearch { filter: key, listing });
    conn.added = None;
    None
}

/// The search's answer for the filter as typed now, when there is one and it holds layers.
fn searched<'a>(conn: &'a crate::ServiceConn, filter: &str) -> Option<&'a Value> {
    conn.search.as_ref().filter(|s| s.filter == filter_key(filter)).and_then(|s| s.listing.as_ref().ok())
}

/// The listed layers matching `filter` (words their title or name contains), with their place in
/// the listing.
fn matching_rows<'a>(layers: &'a [Value], filter: &str) -> Vec<(usize, &'a Value)> {
    let words: Vec<String> = filter.split_whitespace().map(str::to_lowercase).collect();
    let text = |l: &Value, k: &str| l.get(k).and_then(Value::as_str).unwrap_or("").to_lowercase();
    layers
        .iter()
        .enumerate()
        .filter(|(_, l)| words.iter().all(|w| text(l, "title").contains(w.as_str()) || text(l, "name").contains(w.as_str())))
        .collect()
}

/// A fingerprint of what `service_added::added` reads from the map (each layer's id and source,
/// and each tile layer's address). The UI changes them through `map_mut` and `layer_mut`, which
/// leave the session revision alone, so Add From Service's rows are measured against this too.
fn map_stamp(map: &rustgis_engine::map::Map) -> u64 {
    let mut h = DefaultHasher::new();
    map.layers.len().hash(&mut h);
    for l in &map.layers {
        l.id.hash(&mut h);
        l.dataset.source.hash(&mut h);
    }
    map.tiles.len().hash(&mut h);
    for t in &map.tiles {
        t.url.hash(&mut h);
    }
    h.finish()
}

/// The rows Add From Service shows (the first [`SHOWN_LAYERS`] matching the filter), with the
/// command that removes each when it is on the map (`service_added::added`), worked out again only
/// when the session, the map, the listing or the filter changed, not on every frame.
fn refresh_added(app: &mut RustGisApp) {
    let revision = app.session.revision;
    let map = map_stamp(app.session.map());
    let Some(conn) = app.ui.service.as_mut() else { return };
    let filter = &app.ui.service_browse.filter;
    if conn.added.as_ref().is_some_and(|a| a.revision == revision && a.map == map && a.filter == *filter) {
        return;
    }
    // Every layer matching the filter, when all of a listing that stops short were searched: its
    // answer holds only matches (the first 2000), and counts them all.
    let search = searched(conn, filter);
    let was_searched = search.is_some();
    let listing = search.or(conn.listing.as_ref());
    let layers: &[Value] = listing.and_then(|v| v.get("layers")).and_then(Value::as_array).map_or(&[], Vec::as_slice);
    let (matched, shown): (usize, Vec<usize>) = match search {
        Some(v) => {
            (v.get("matched").and_then(Value::as_u64).map_or(layers.len(), |m| m as usize), (0..layers.len().min(SHOWN_LAYERS)).collect())
        }
        None => {
            let matching = matching_rows(layers, filter);
            (matching.len(), matching.into_iter().take(SHOWN_LAYERS).map(|(i, _)| i).collect())
        }
    };
    let removals = rustgis_engine::cmd::service_added::added(app.session.map(), layers, &shown);
    let rows = shown.into_iter().map(|i| (i, removals.get(i).cloned().flatten())).collect();
    conn.added = Some(crate::ServiceAdded { revision, map, filter: filter.clone(), matched, searched: was_searched, rows });
}

/// Add From Service: a WMS, WMTS, WFS, WCS, OGC API Features or ArcGIS REST service by its address
/// (or a catalogue searched for them, `cswui`).
/// Connect fetches its capabilities in the background; its layers are then listed, each with an
/// Add button (map layers become tile layers, features are downloaded).
fn add_service(app: &mut RustGisApp, ui: &mut egui::Ui) -> bool {
    const KINDS: [(&str, &str); 8] = [
        ("auto", "Automatic"),
        ("wms", "WMS"),
        ("wmts", "WMTS"),
        ("wfs", "WFS"),
        ("wcs", "WCS"),
        ("ogcapi", "OGC API Features and Tiles"),
        ("arcgis", "ArcGIS REST"),
        ("csw", "Catalogue search (CSW)"),
    ];
    if app.dialogs.mode == "new" {
        app.dialogs.mode = "auto";
    }
    let list = crate::sourcespane::connections_snapshot(app);
    let address = if app.dialogs.mode == "csw" { &app.ui.csw.url } else { &app.dialogs.text };
    let current = crate::connectionui::picked(&list, app.dialogs.connection.as_deref(), address);
    if let Some(c) = crate::connectionui::picker(ui, "service_saved", &list, crate::connectionui::SERVICE_KINDS, current) {
        if let Err(e) = crate::connectionui::open_connection(app, &c) {
            app.dialogs.error = Some(e);
        }
        return false;
    }
    let kinds = |app: &mut RustGisApp, ui: &mut egui::Ui| {
        let input_label = ui.label(tl!("Type"));
        let shown = KINDS.iter().find(|(c, _)| *c == app.dialogs.mode).map(|(_, l)| tl!(*l).to_string()).unwrap_or_default();
        egui::ComboBox::from_id_salt("service_kind")
            .selected_text(shown)
            .width(240.0)
            .show_ui(ui, |ui| {
                for (code, label) in KINDS {
                    ui.selectable_value(&mut app.dialogs.mode, code, tl!(label));
                }
            })
            .response
            .labelled_by(input_label.id);
    };
    // A catalogue: searched for records, whose links connect here or download.
    if app.dialogs.mode == "csw" {
        ui.label(egui::RichText::new(tl!("A catalogue's (CSW 2.0.2) address: search its records by words and, if you like, the map's area, then add the services and files they link to.")).weak());
        crate::cswui::form(app, ui, kinds);
        return false;
    }
    ui.label(egui::RichText::new(tl!("A map, feature or coverage service's address: WMS, WMTS, WFS, WCS, OGC API Features or Tiles, or an ArcGIS FeatureServer, MapServer, ImageServer or VectorTileServer (or a services directory, to browse).")).weak());
    let mut connect = false;
    egui::Grid::new("service").num_columns(2).spacing(vec2(10.0, 8.0)).show(ui, |ui| {
        let input_label = ui.label(tl!("Address"));
        let r = ui.add(crate::move_token::address_box(app).hint_text("https://…/wms").desired_width(420.0)).labelled_by(input_label.id);
        if r.changed() {
            app.dialogs.move_token = Default::default();
        }
        connect |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.end_row();
        kinds(app, ui);
        ui.end_row();
    });
    crate::move_token::offer(app, ui);
    let t = Tokens::get(ui.ctx());
    ui.horizontal(|ui| {
        let label = if app.dialogs.move_token.enabled { tl!("Move and Connect") } else { tl!("Connect") };
        connect |= crate::widgets::dialog_button(ui, label, Some(t.accent), vec2(96.0, 28.0)).clicked();
    });
    // A secured ArcGIS service: sign in to its portal first.
    if crate::arcgisui::wanted(app) {
        crate::arcgisui::section(app, ui);
    }
    if connect {
        let url = app.dialogs.text.trim().to_string();
        app.dialogs.error = None;
        app.dialogs.info = None;
        if url.is_empty() {
            app.dialogs.error = Some(tl!("Give the service's web address").to_string());
        } else {
            let mut p = json!({"url": url, "type": app.dialogs.mode});
            if let Err(e) = crate::move_token::prepare(app, ui.ctx(), &mut p).and_then(|()| app.run("ui.addService", p)) {
                app.dialogs.error = Some(e);
            }
        }
    }
    // The service: connecting, an error, or its layers.
    let mut add: Option<Value> = None;
    let mut remove: Option<(Removal, String)> = None;
    let mut import = None;
    // A directory's folder or service to open, or Back to the directory before.
    let mut open: Option<String> = None;
    let mut back = false;
    let keepable = app.ui.service.as_ref().and_then(|conn| {
        let (url, kind) = app.ui.service_browse.back.first().map(|(u, k)| (u.as_str(), *k)).unwrap_or((&conn.url, conn.kind));
        // The address as typed: one read through a login is matched and kept without its binding.
        let url = rustgis_engine::data::login_address::inner(url);
        crate::connectionui::picked(&list, app.dialogs.connection.as_deref(), url).is_none().then(|| (url.to_string(), kind))
    });
    let mut keep_root = false;
    if let Some(due) = search_all(app) {
        ui.ctx().request_repaint_after(due);
    }
    refresh_added(app);
    if let Some(conn) = &app.ui.service {
        ui.separator();
        if let Some(e) = &conn.error {
            ui.push_id("service_error", |ui| crate::diagnosticlog::error_line(ui, e, |text| text.color(t.red)));
        }
        // A refused or failed request: plainly, with what the server said folded below (#509).
        if let Some(f) = &conn.failure {
            crate::failureui::show(ui, f, &t);
        }
        // A folder or service that didn't load (no list drawn, so no Back there): Back here.
        if conn.listing.is_none()
            && (conn.error.is_some() || conn.failure.is_some())
            && !app.ui.service_browse.back.is_empty()
            && ui.button(tl!("Back")).clicked()
        {
            back = true;
        }
        if let Some(v) = &conn.listing {
            let kind = v.get("kind").and_then(Value::as_str).unwrap_or("");
            let title = v.get("title").and_then(Value::as_str).unwrap_or("");
            // Borrowed, not cloned: the dialog draws every frame.
            let none = Vec::new();
            let layers = v.get("layers").and_then(Value::as_array).unwrap_or(&none);
            let grouped = kind.starts_with("OGC API");
            // A listing that stops short counts them all, and says so here in the dialog's own
            // words instead of its note: the filter searches all of them (`search_all`).
            let listed_note = v.get("listedNote").and_then(Value::as_str);
            let count = crate::connectionui::layer_count(v);
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(crate::i18n::fmt(
                        "{kind} {title}: {count} layers",
                        &[("kind", kind), ("title", title), ("count", &count)],
                    ))
                    .strong(),
                );
                if keepable.is_some() && conn.pending.is_none() && conn.error.is_none() && conn.failure.is_none() {
                    keep_root = crate::connectionui::keep_button(ui);
                }
            });
            for n in v.get("notes").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
                if Some(n) != listed_note {
                    ui.label(egui::RichText::new(n).small().weak());
                }
            }
            // The filter searches all of them, once typing pauses (`search_all`).
            if listed_note.is_some() {
                let key = filter_key(&app.ui.service_browse.filter);
                let line = if key.is_empty() {
                    Some(crate::i18n::fmt(
                        "The first {n} of them are listed; the filter searches all of them.",
                        &[("n", &layers.len().to_string())],
                    ))
                } else {
                    match conn.search.as_ref().filter(|s| s.filter == key).map(|s| &s.listing) {
                        None => {
                            let total = v.get("total").and_then(Value::as_u64).map_or(layers.len().to_string(), |n| n.to_string());
                            Some(crate::i18n::fmt("Searching all {total} layers…", &[("total", &total)]))
                        }
                        Some(Err(e)) => {
                            ui.push_id("search_error", |ui| crate::diagnosticlog::error_line(ui, e, |text| text.color(t.red)));
                            None
                        }
                        // The search's own notes, beside the listing's: more matches than it
                        // lists (its `listedNote`), or a list cut by its addresses' length.
                        Some(Ok(found)) => {
                            let shown: Vec<&str> =
                                v.get("notes").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
                            for n in found.get("notes").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
                                if !shown.contains(&n) {
                                    ui.label(egui::RichText::new(n).small().weak());
                                }
                            }
                            None
                        }
                    }
                };
                if let Some(line) = line {
                    ui.label(egui::RichText::new(line).small().weak());
                }
            }
            // A long list is filtered by words; a directory's services lead back to it.
            let browse = &mut app.ui.service_browse;
            if !browse.back.is_empty() || layers.len() > 12 {
                ui.horizontal(|ui| {
                    if !browse.back.is_empty() && ui.button(tl!("Back")).clicked() {
                        back = true;
                    }
                    if layers.len() > 12 {
                        let input_label = ui.label(tl!("Filter"));
                        ui.add(egui::TextEdit::singleline(&mut browse.filter).hint_text(tl!("words in the name")).desired_width(260.0))
                            .labelled_by(input_label.id);
                    }
                });
            }
            // Layers that change with time (NASA GIBS's, swisstopo's maps by year) are added at a
            // date; empty, at the service's default.
            if layers.iter().any(|l| l.get("time").is_some()) {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        let mut follow = !browse.fixed;
                        let input_label = ui.label(tl!("Date"));
                        ui.add_enabled(
                            browse.fixed,
                            egui::TextEdit::singleline(&mut browse.time).hint_text(tl!("its default")).desired_width(120.0),
                        )
                        .labelled_by(input_label.id);
                        if ui
                            .checkbox(&mut follow, tl!("Follow the time slider"))
                            .on_hover_text(tl!("Step through the layer's times with the time slider (View › Time), which starts with them"))
                            .changed()
                        {
                            browse.fixed = !follow;
                        }
                    });
                    ui.label(
                        egui::RichText::new(tl!("for the layers that change with time, as they list their times (2024-06-01, 1995)"))
                            .small()
                            .weak(),
                    );
                });
                ui.separator();
            }
            // Feature layers come whole, or only the features crossing the map's view.
            if !grouped && layers.iter().any(|l| l["offer"]["type"] == "features") {
                ui.checkbox(&mut browse.area, tl!("Only the map's area"))
                    .on_hover_text(tl!("Feature layers: ask the service only for the features that cross the map's view"));
            }
            // Map tile layers can be added masked by one of the map's polygon layers (#2530).
            // (In the listing, or found by the search shown, as the rows below are.)
            let found =
                searched(conn, &browse.filter).and_then(|v| v.get("layers")).and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
            if let Some(polygons) = crate::serviceui::mask_offer(app.session.map(), &mut browse.mask, layers, found) {
                let enabled = !polygons.is_empty() || browse.mask.is_some();
                ui.add_enabled_ui(enabled, |ui| {
                    ui.horizontal(|ui| {
                        let input_label = ui.label(tl!("Mask"));
                        let shown = browse.mask.as_deref().map_or_else(|| tl!("No mask").to_string(), crate::i18n::shaped);
                        egui::ComboBox::from_id_salt("service_mask")
                            .selected_text(shown)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut browse.mask, None, tl!("No mask"));
                                for name in polygons {
                                    let text = crate::i18n::shaped(&name);
                                    ui.selectable_value(&mut browse.mask, Some(name), text);
                                }
                            })
                            .response
                            .labelled_by(input_label.id);
                    });
                })
                .response
                .on_hover_text(tl!("Map tile layers added from here (WMS, WMTS, OGC API map tiles, map services) are drawn only inside this polygon layer's shapes. Other layers (features, coverages, styles, vector tiles) can't be masked: they are refused while a mask is chosen."))
                .on_disabled_hover_text(tl!("Add a polygon layer to the map to mask map tile layers with it"));
            }
            if grouped && layers.iter().any(|l| l["offer"]["type"] == "features") {
                ui.horizontal(|ui| {
                    let input_label = ui.label(tl!("Name"));
                    ui.add(egui::TextEdit::singleline(&mut app.ui.service_group_name)).labelled_by(input_label.id);
                    let ready = conn.pending.is_none() && conn.error.is_none() && conn.failure.is_none() && app.ui.service_import.is_none();
                    if ui.add_enabled(ready, egui::Button::new(tl!("Import All"))).clicked() {
                        let mut p = json!({"url":conn.url,"name":app.ui.service_group_name,"text":conn.text,"documents":conn.documents});
                        if conn.kind != "auto" {
                            p["type"] = json!(conn.kind);
                        }
                        import = Some(p);
                    }
                });
            }
            let added = conn.added.as_ref();
            let rows: &[(usize, Option<Removal>)] = added.map_or(&[], |a| a.rows.as_slice());
            // A search's rows are places in its answer, which holds only matches.
            let row_layers = match added.filter(|a| a.searched) {
                Some(_) => {
                    searched(conn, &app.ui.service_browse.filter).and_then(|v| v.get("layers")).and_then(Value::as_array).unwrap_or(&none)
                }
                None => layers,
            };
            if let Some(a) = added.filter(|a| a.matched > SHOWN_LAYERS) {
                ui.label(
                    egui::RichText::new(crate::i18n::fmt(
                        "{n} of {m} are listed.",
                        &[("n", &SHOWN_LAYERS.to_string()), ("m", &a.matched.to_string())],
                    ))
                    .small()
                    .weak(),
                );
            }
            let ui_width = ui.available_width();
            egui::Resize::default()
                .id_salt("add_service_layers")
                .default_height(280.0)
                .min_height(100.0)
                .max_height(350.0)
                .resizable(true)
                .min_width(ui_width.min(560.0))
                .max_width(750.0)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().id_salt("add_service_layers_scroll").auto_shrink([false, false]).show(ui, |ui| {
                        let style = ui.style().clone();
                        for (i, removal) in rows {
                            let Some(l) = row_layers.get(*i) else { continue };
                            ui.horizontal(|ui| {
                                ui.add_space(2.0);
                                let kind = l.get("offer").and_then(|o| o.get("type")).and_then(Value::as_str);

                                let name = l.get("name").and_then(Value::as_str).unwrap_or("");
                                let title = l.get("title").and_then(Value::as_str).unwrap_or(name);
                                let removal = removal.as_ref();
                                if kind == Some("service") {
                                    if ui.small_button(tl!("Open")).clicked() {
                                        open = l.get("offer").and_then(|o| o.get("url")).and_then(Value::as_str).map(str::to_string);
                                    }
                                } else if grouped && kind == Some("features") {
                                    // Import All adds these as one group: the row says whether its
                                    // collection is in it; the child is removed in the Layers pane.
                                    if removal.is_some() {
                                        ui.label(egui::RichText::new(tl!("On the map")).small().weak());
                                    }
                                } else {
                                    let label = if removal.is_some() { tl!("Remove") } else { tl!("Add") };
                                    if ui.small_button(label).clicked() {
                                        match removal {
                                            Some((command, params)) => remove = Some(((command, params.clone()), title.to_string())),
                                            None => add = Some(l.clone()),
                                        }
                                    }
                                }
                                let what = match kind {
                                    Some("features") => tl!("features"),
                                    Some("style") => tl!("style"),
                                    Some("coverage") => tl!("coverage"),
                                    Some("service") if name.ends_with('/') => tl!("folder"),
                                    Some("service") => tl!("service"),
                                    _ if l.get("time").is_some() => tl!("map by date"),
                                    _ => tl!("map"),
                                };

                                let mut job = egui::text::LayoutJob::default();
                                egui::RichText::new(format!("{title}  ")).append_to(
                                    &mut job,
                                    &style,
                                    egui::FontSelection::Default,
                                    egui::Align::Center,
                                );
                                egui::RichText::new(what).small().weak().append_to(
                                    &mut job,
                                    &style,
                                    egui::FontSelection::Default,
                                    egui::Align::Center,
                                );
                                ui.add(egui::Label::new(job).wrap()).on_hover_ui(|ui| {
                                    ui.label(name);
                                    if let Some(t) = l.get("time") {
                                        let values: Vec<&str> =
                                            t["values"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                                        let default = t["default"].as_str().unwrap_or("");
                                        // The first and last few of a long list (`service.layers` lists
                                        // those, with how many there are).
                                        let count = t["count"].as_u64().and_then(|c| usize::try_from(c).ok()).unwrap_or(values.len());
                                        let half = values.len() / 2;
                                        let times = if count > values.len() {
                                            format!(
                                                "{}, …, {}",
                                                values.get(..half).unwrap_or(&[]).join(", "),
                                                values.get(half..).unwrap_or(&[]).join(", ")
                                            )
                                        } else {
                                            values.join(", ")
                                        };
                                        ui.label(crate::i18n::fmt(
                                            "Its default: {default}. Its times: {times}",
                                            &[("default", default), ("times", &times)],
                                        ));
                                    }
                                });
                            });
                        }
                    });
                });
        }
        if let Some(pending) = &conn.pending {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(crate::i18n::fmt("Connecting to {url}…", &[("url", &rustgis_engine::sources::redact_output(pending))]));
                if let Some(reading) = &conn.reading
                    && ui.button(tl!("Cancel")).clicked()
                {
                    reading.control.cancel();
                }
            });
        }
    }
    if keep_root && let Some((url, kind)) = keepable {
        // "auto" is the dialog's detection mode; saved connections call that kind "service".
        match crate::connectionui::keep(app, json!({"kind": if kind == "auto" { "service" } else { kind }, "address": url})) {
            Ok(id) => {
                app.dialogs.connection = Some(id.clone());
                if let Some(source) = &mut app.ui.service {
                    source.connection = Some(id);
                }
            }
            Err(e) => app.dialogs.error = Some(e),
        }
    }
    // Import All adds feature collections, which can't be given a mask (#2530).
    let import = match crate::serviceui::mask_refused(app.ui.service_browse.mask.as_deref(), None) {
        Err(e) if import.is_some() => {
            app.dialogs.error = Some(e);
            None
        }
        _ => import,
    };
    if let Some(mut p) = import {
        let connection = app.ui.service.as_ref().and_then(|source| source.connection.clone());
        let url = p.get("url").and_then(Value::as_str).unwrap_or("");
        if let Some(id) = crate::serviceui::connection_for(app, connection.as_deref(), url) {
            p["connection"] = json!(id);
        }
        if let Err(e) = app.run("ui.importService", p) {
            app.dialogs.error = Some(e);
        }
    }
    if let Some(((command, params), title)) = remove {
        match app.run(command, params) {
            Ok(_) => app.dialogs.info = Some(crate::i18n::fmt("Removed {name}", &[("name", &title)])),
            Err(e) => app.dialogs.error = Some(e),
        }
        app.map.invalidate();
    }
    // Into a directory's folder or service, keeping the way back; or back out of it.
    let here = app.ui.service.as_ref().map(|c| (c.url.clone(), c.kind));
    if let (Some(url), Some(here)) = (open, here) {
        // A directory read from the internet lists folders and services there only.
        use rustgis_engine::data::ogc::capabilities_url;
        let kind_of = |kind: &'static str| (kind != "auto").then_some(kind);
        if cache::ceiling_for(&capabilities_url(&here.0, kind_of(here.1))) == Reach::Public {
            cache::restrict_to_public(&capabilities_url(&url, Some("arcgis")));
        }
        let before = app.ui.service_browse.back.clone();
        let mut way = before.clone();
        way.push(here);
        go_to(app, &url, "arcgis", way, before);
    } else if back && let Some((url, kind)) = app.ui.service_browse.back.pop() {
        let way = app.ui.service_browse.back.clone();
        let mut before = way.clone();
        before.push((url.clone(), kind));
        go_to(app, &url, kind, way, before);
    }
    if app.ui.service_import.is_some() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(tl!("Downloading…"));
        });
    }
    if let (Some(l), Some(conn)) = (add, &app.ui.service) {
        let src = crate::serviceui::ServiceSource {
            url: conn.url.clone(),
            kind: conn.kind,
            text: conn.text.clone().unwrap_or_default(),
            documents: conn.documents.clone(),
        };
        // Features are downloaded in the background, as From URL… does; map layers are added now.
        let time = crate::webdataui::fixed_or_slider(app.ui.service_browse.fixed, &app.ui.service_browse.time);
        // The view's area, for a feature layer only: a map layer never asks for one, so an
        // unknown view can't stop it.
        let features = l["offer"]["type"] == "features";
        let area =
            (features && app.ui.service_browse.area).then(|| rustgis_engine::cmd::catalogs::area(&app.session, &Value::Null)).transpose();
        // A new add's line replaces the last one's, error included (#1453): a download still on its
        // way then lands without it, so it can't hide this add's error.
        app.dialogs.info = None;
        app.dialogs.error = None;
        let mask = app.ui.service_browse.mask.clone();
        match area.and_then(|area| crate::serviceui::add_layer(app, &src, &l, &time, area, true, mask.as_deref())) {
            Ok(line) => app.dialogs.info = Some(line),
            Err(e) => app.dialogs.error = Some(e),
        }
        app.map.invalidate();
    }
    if let Some(i) = &app.dialogs.info {
        ui.label(egui::RichText::new(i).small());
    }
    false
}

/// Add Data From URL: a file on the web, downloaded and added (a PMTiles archive is read in place).
fn add_url(app: &mut RustGisApp, ui: &mut egui::Ui) -> bool {
    let hint = if cfg!(target_arch = "wasm32") {
        tl!(
            "GeoJSON, CSV, GeoParquet, FlatGeobuf, GeoPackage, zipped Shapefiles, KML, GPX or GeoTIFF, up to 256 MB; the server must allow requests from web pages (CORS)."
        )
    } else {
        tl!("GeoJSON, CSV, GeoParquet, FlatGeobuf, GeoPackage, zipped Shapefiles, KML, GPX or GeoTIFF, up to 512 MB.")
    };
    ui.label(egui::RichText::new(hint).weak());
    if !cfg!(target_arch = "wasm32") {
        let packages = tl!("An ArcGIS package too (.ppkx, .mpkx, .lpkx, .mpk or .lpk), unpacked to the packages folder.");
        ui.label(egui::RichText::new(packages).weak());
    }
    let vector = rustgis_engine::data::source::is_remote_name(app.dialogs.text.trim());
    egui::Grid::new("url").num_columns(2).spacing(vec2(10.0, 8.0)).show(ui, |ui| {
        let input_label = ui.label(tl!("Address"));
        let edit = ui
            .add(crate::move_token::address_box(app).hint_text("https://…/data.geojson").desired_width(400.0))
            .labelled_by(input_label.id);
        if edit.changed() {
            app.dialogs.move_token = Default::default();
            app.dialogs.connection = None;
        }
        focus_dialog_box(app, ui, edit.id);
        ui.end_row();
        let input_label = ui.label(tl!("Name"));
        ui.add(egui::TextEdit::singleline(&mut app.dialogs.a).hint_text(tl!("from the address")).desired_width(400.0))
            .labelled_by(input_label.id);
        ui.end_row();
        if vector {
            let input_label = ui.label(tl!("Area (optional)"));
            ui.add(egui::TextEdit::singleline(&mut app.dialogs.area).hint_text(tl!("min x, min y, max x, max y")).desired_width(400.0))
                .labelled_by(input_label.id)
                .on_hover_text(tl!("Use the file's coordinate system. The layer will contain only features whose bounds meet this box."));
            ui.end_row();
        }
    });
    // What the address can be asked besides itself, as the engine lists it; the ticked ones are
    // kept by key, so an option the address no longer has isn't sent.
    let options = rustgis_engine::cmd::layer::url_options(&app.dialogs.text);
    egui::CollapsingHeader::new(tl!("Advanced")).id_salt("url_advanced").show(ui, |ui| {
        if options.is_empty() {
            ui.label(egui::RichText::new(tl!("This address has no advanced options.")).weak());
        }
        for option in &options {
            let mut on = app.dialogs.list.iter().any(|k| k == option.key);
            if ui.checkbox(&mut on, tl!(option.label)).on_hover_text(tl!(option.help)).changed() {
                app.dialogs.list.retain(|k| k != option.key);
                if on {
                    app.dialogs.list.push(option.key.to_string());
                }
            }
        }
    });
    crate::move_token::offer(app, ui);
    let label = if app.dialogs.move_token.enabled { "Move and Add" } else { "Add" };
    let ctx = ui.ctx().clone();
    buttons(app, ui, label, move |app| {
        let url = app.dialogs.text.trim().to_string();
        if url.is_empty() {
            return Err(tl!("Give the file's web address").to_string());
        }
        let mut p = json!({"url": url, "name": app.dialogs.a.trim()});
        if vector && !app.dialogs.area.trim().is_empty() {
            let bbox = app
                .dialogs
                .area
                .split(',')
                .map(|v| v.trim().parse::<f64>())
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| tl!("Enter four comma-separated coordinates for the area.").to_string())?;
            p["bbox"] = json!(bbox);
        }
        for option in &options {
            if app.dialogs.list.iter().any(|k| k == option.key) {
                p[option.key] = option.value.clone();
            }
        }
        crate::move_token::prepare(app, &ctx, &mut p)?;
        crate::move_token::submit_url(app, p)
    })
}

/// Add From Database: a PostgreSQL/PostGIS, MySQL/MariaDB or SQL Server connection (or a DuckDB
/// file), its password (kept for the session only) and one table or all of them.
fn add_database(app: &mut RustGisApp, ui: &mut egui::Ui) -> bool {
    ui.label(egui::RichText::new(tl!("A PostgreSQL/PostGIS connection (host=… port=… dbname=… user=…, or a postgresql:// address), a MySQL or MariaDB address (mysql://user@host:3306/database), a SQL Server address (mssql://user@host:1433/database) or a DuckDB file. PostGIS, MySQL, MariaDB and SQL Server tables are read live, large ones a view at a time; the password is kept until RustGIS closes, never in the project.")).weak());
    // A bare connection string is a PostgreSQL one.
    let database = |a: &str| {
        let a = a.trim();
        if a.contains('=') && !a.contains("://") && !a.to_ascii_lowercase().starts_with("postgres:") {
            format!("postgres:{a}")
        } else {
            a.to_string()
        }
    };
    let connections = crate::sourcespane::connections_snapshot(app);
    let typed = database(&app.dialogs.a);
    let current = crate::connectionui::picked(&connections, app.dialogs.connection.as_deref(), &typed);
    #[cfg(not(target_arch = "wasm32"))]
    let postgres = rustgis_engine::connections::database_kind(&typed) == Some("postgres");
    let mut pick = None;
    let mut list = false;
    egui::Grid::new("database").num_columns(2).spacing(vec2(10.0, 8.0)).show(ui, |ui| {
        let kinds = rustgis_engine::connections::DATABASE_KINDS;
        if connections.iter().any(|c| kinds.contains(&c.kind.as_str())) {
            ui.label(tl!("Saved connection"));
            pick = crate::connectionui::picker_combo(ui, "database_saved", &connections, kinds, current);
            ui.end_row();
        }
        let input_label = ui.label(tl!("Connection"));
        ui.add(egui::TextEdit::singleline(&mut app.dialogs.a).hint_text("host=localhost dbname=gis user=postgres").desired_width(280.0))
            .labelled_by(input_label.id);
        ui.end_row();
        let input_label = ui.label(tl!("Password"));
        ui.add(
            egui::TextEdit::singleline(&mut app.dialogs.b)
                .password(true)
                .hint_text(tl!("none, or from PGPASSWORD, MYSQL_PWD or SQLCMDPASSWORD"))
                .desired_width(280.0),
        )
        .labelled_by(input_label.id);
        ui.end_row();
        let table_label = ui.label(tl!("Table"));
        ui.horizontal(|ui| {
            let shown = if app.dialogs.c.is_empty() { tl!("All tables with geometry").to_string() } else { app.dialogs.c.clone() };
            egui::ComboBox::from_id_salt("db_table")
                .selected_text(shown)
                .width(190.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut app.dialogs.c, String::new(), tl!("All tables with geometry"));
                    for t in app.dialogs.list.clone() {
                        ui.selectable_value(&mut app.dialogs.c, t.clone(), t);
                    }
                })
                .response
                .labelled_by(table_label.id)
                .on_hover_text(tl!("Table"));
            list = ui.button(tl!("List Tables")).clicked();
        });
        ui.end_row();
        let input_label = ui.label(tl!("Coordinate system"));
        ui.add(egui::TextEdit::singleline(&mut app.dialogs.text).hint_text(tl!("of a geometry that doesn't say")).desired_width(280.0))
            .labelled_by(input_label.id);
        ui.end_row();
        // A PostgreSQL table can instead be loaded whole, to be edited and saved back to it.
        #[cfg(not(target_arch = "wasm32"))]
        if postgres {
            ui.label("");
            ui.checkbox(&mut app.dialogs.edit, tl!("Load for editing")).on_hover_text(tl!(
                "Load the table whole (up to 100,000 rows) so its edits can be saved back to it with Edit › Save to PostGIS. It needs a single-column integer primary key."
            ));
            ui.end_row();
            if app.dialogs.edit {
                let input_label = ui.label(tl!("Condition"));
                ui.add(
                    egui::TextEdit::singleline(&mut app.dialogs.d)
                        .hint_text(tl!("optional, such as population > 10000"))
                        .desired_width(280.0),
                )
                .labelled_by(input_label.id);
                ui.end_row();
                let input_label = ui.label(tl!("Most rows"));
                ui.add(egui::TextEdit::singleline(&mut app.dialogs.e).hint_text("100000").desired_width(280.0)).labelled_by(input_label.id);
                ui.end_row();
            }
        }
    });
    #[cfg(not(target_arch = "wasm32"))]
    postgis_connected(app, ui);
    // The tables listed and the one chosen belong to the address they were listed for.
    if app.dialogs.listed.as_deref().is_some_and(|l| l != database(&app.dialogs.a)) {
        app.dialogs.listed = None;
        app.dialogs.list.clear();
        app.dialogs.c.clear();
        app.dialogs.info = None;
    }
    if let Some(c) = pick {
        if let Err(e) = crate::connectionui::open_connection(app, &c) {
            app.dialogs.error = Some(e);
        }
        return false;
    }
    if list {
        let p = json!({"database": database(&app.dialogs.a), "password": app.dialogs.b});
        match app.run("info.databaseTables", p) {
            Ok(v) => {
                app.dialogs.list = v["layers"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)).collect();
                app.dialogs.listed = Some(database(&app.dialogs.a));
                app.dialogs.error = None;
                app.dialogs.info = Some(crate::i18n::fmt("{n} tables with geometry", &[("n", &app.dialogs.list.len().to_string())]));
            }
            Err(e) => {
                // What a failed listing leaves can't be tied to an address any more, so it goes too.
                app.dialogs.listed = None;
                app.dialogs.list.clear();
                app.dialogs.c.clear();
                app.dialogs.info = None;
                app.dialogs.error = Some(e);
            }
        }
    }
    ui.horizontal(|ui| {
        let address = database(&app.dialogs.a);
        if app.dialogs.listed.as_deref() == Some(address.as_str())
            && let Some(kind) = rustgis_engine::connections::database_kind(&address)
            && crate::connectionui::picked(&connections, app.dialogs.connection.as_deref(), &address).is_none()
            && crate::connectionui::keep_button(ui)
        {
            match crate::connectionui::keep(app, json!({"kind": kind, "address": address})) {
                Ok(id) => app.dialogs.connection = Some(id),
                Err(e) => app.dialogs.error = Some(e),
            }
        }
    });
    buttons(app, ui, "Add", |app| {
        let address = database(&app.dialogs.a);
        if app.dialogs.edit && rustgis_engine::connections::database_kind(&address) == Some("postgres") {
            return add_for_editing(app, address);
        }
        let mut p = json!({"database": address, "password": app.dialogs.b});
        for (key, v) in [("layer", &app.dialogs.c), ("crs", &app.dialogs.text)] {
            if !v.trim().is_empty() {
                p[key] = json!(v.trim());
            }
        }
        let r = app.run("layer.addDatabase", p).map(|_| ());
        // The password is the session's to keep, not the dialog's.
        if r.is_ok() {
            app.dialogs.b.clear();
        }
        r
    })
}

/// Parses a non-negative whole number, allowing optional 3-digit comma grouping (`1,000`).
fn parse_whole_number(text: &str) -> Result<u64, String> {
    let input = text.trim();
    let mut groups = input.split(',');
    let first = groups.next().unwrap_or_default();
    let grouped = first.len() != input.len();
    if grouped
        && (first.is_empty()
            || first.len() > 3
            || !first.bytes().all(|b| b.is_ascii_digit())
            || !groups.all(|group| group.len() == 3 && group.bytes().all(|b| b.is_ascii_digit())))
    {
        return Err(tl!("Most rows: a whole number").to_string());
    }
    let n: u64 =
        if grouped { input.replace(',', "").parse() } else { input.parse() }.map_err(|_| tl!("Most rows: a whole number").to_string())?;
    Ok(n)
}

/// Add From Database with Load for editing: connects to the PostgreSQL database for editing
/// (`pg.connect`) and loads the chosen table whole (`pg.addLayer`).
fn add_for_editing(app: &mut RustGisApp, address: String) -> Result<(), String> {
    let d = &app.dialogs;
    let table = d.c.trim();
    if table.is_empty() {
        return Err(tl!("Choose a table to load for editing").to_string());
    }
    let mut p = json!({"table": table});
    for (key, v) in [("where", &d.d), ("crs", &d.text)] {
        if !v.trim().is_empty() {
            p[key] = json!(v.trim());
        }
    }
    if !d.e.trim().is_empty() {
        p["limit"] = json!(parse_whole_number(&d.e)?);
    }
    let connect = json!({"connection": address, "password": d.b});
    app.run("pg.connect", connect)?;
    // The password is the session's to keep, not the dialog's.
    app.dialogs.b.clear();
    app.run("pg.addLayer", p).map(|_| ())
}

/// Picks the GeoPackage file to add a feature table from.
#[cfg(not(target_arch = "wasm32"))]
fn pick_gpkg_file(app: &mut RustGisApp) {
    let opened = app.dialogs.opened;
    let _ = app.ask_open_file(None, &["gpkg"], Some(tl!("GeoPackage")), move |app, picked| {
        if let Some(path) = picked {
            if app.dialogs.open != Some("gpkgAddLayer") || app.dialogs.opened != opened {
                crate::stale_pick(app, crate::tl!("the dialog"));
                return Ok(Value::Null);
            }
            app.dialogs.a = path;
        }
        Ok(Value::Null)
    });
}

/// Load one GeoPackage feature table whole, to be edited and saved back to its file.
fn gpkg_add_layer(app: &mut RustGisApp, ui: &mut egui::Ui) -> bool {
    ui.label(egui::RichText::new(tl!("Loads one feature table of a GeoPackage on this computer (up to 100,000 rows) so its edits can be saved back to that table with Edit › Save to GeoPackage. It needs an INTEGER PRIMARY KEY.")).weak());
    let mut list = false;
    egui::Grid::new("gpkg_add_layer").num_columns(2).spacing(vec2(10.0, 8.0)).show(ui, |ui| {
        let input_label = ui.label(tl!("File"));
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut app.dialogs.a).desired_width(260.0)).labelled_by(input_label.id);
            #[cfg(not(target_arch = "wasm32"))]
            if ui.button(tl!("Browse…")).clicked() {
                pick_gpkg_file(app);
            }
        });
        ui.end_row();
        let input_label = ui.label(tl!("Table"));
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("gpkg_table")
                .selected_text(app.dialogs.c.clone())
                .width(190.0)
                .show_ui(ui, |ui| {
                    for table in app.dialogs.list.clone() {
                        ui.selectable_value(&mut app.dialogs.c, table.clone(), table);
                    }
                })
                .response
                .labelled_by(input_label.id);
            list = ui.button(tl!("List Tables")).clicked();
        });
        ui.end_row();
        let input_label = ui.label(tl!("Most rows"));
        ui.add(egui::TextEdit::singleline(&mut app.dialogs.e).hint_text("100000").desired_width(280.0)).labelled_by(input_label.id);
        ui.end_row();
    });
    if app.dialogs.listed.as_deref().is_some_and(|path| path != app.dialogs.a.trim()) {
        app.dialogs.listed = None;
        app.dialogs.list.clear();
        app.dialogs.c.clear();
        app.dialogs.info = None;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if app.dialogs.listing.as_ref().is_some_and(|(path, _)| path != app.dialogs.a.trim()) {
        app.dialogs.listing = None;
    }
    // Listed here, on the frame: a GeoPackage's tables in place, without reading their features;
    // a file of several layers (a KML, a zip) only within the size every computer reads, as
    // before #2408, as it is read whole to list it.
    #[cfg(not(target_arch = "wasm32"))]
    tables_landed(app);
    let path = app.dialogs.a.trim().to_string();
    // Only a file of several layers is refused past the floor: it is read whole to list it. Others
    // are listed as before #2408 (a Shapefile or FlatGeobuf by name, a spreadsheet by its sheets).
    // The browser has no file paths to measure; a file comes in there by upload, within its limit.
    #[cfg(not(target_arch = "wasm32"))]
    let too_large = || {
        rustgis_engine::data::io::is_multi_layer_name(&path)
            && std::fs::metadata(&path).is_ok_and(|m| m.len() > rustgis_engine::data::io::BYTES_FLOOR)
    };
    #[cfg(target_arch = "wasm32")]
    let too_large = || false;
    if list {
        // Any new List Tables request supersedes a package listing still on its way, including
        // synchronous listings, size refusals and admission failures.
        #[cfg(not(target_arch = "wasm32"))]
        {
            app.dialogs.listing = None;
        }
    }
    if list && too_large() {
        app.dialogs.listed = None;
        app.dialogs.list.clear();
        app.dialogs.c.clear();
        app.dialogs.info = None;
        app.dialogs.error = Some(crate::i18n::fmt(
            "List Tables reads a file of several layers (a KML, a zip) whole, up to {limit} MiB; add it with Add Data",
            &[("limit", &(rustgis_engine::data::io::BYTES_FLOOR >> 20).to_string())],
        ));
    } else if list {
        let p = json!({"path": path});
        // An ArcGIS package is unpacked and listed off the frame (#4650); what lands fills the list.
        #[cfg(not(target_arch = "wasm32"))]
        if app.reads_off_frame && rustgis_engine::cmd::layer::lists_package_ahead(&p) {
            let slot = crate::Slot::default();
            match crate::readjob::run_with_reply(app, "info.fileLayers", p, slot.clone()) {
                Ok(_) => app.dialogs.listing = Some((path.clone(), slot)),
                Err(e) => tables_listed(app, &path, Err(e)),
            }
        } else {
            let listed = app.run("info.fileLayers", p);
            tables_listed(app, &path, listed);
        }
        #[cfg(target_arch = "wasm32")]
        {
            let listed = app.run("info.fileLayers", p);
            tables_listed(app, &path, listed);
        }
    }
    buttons(app, ui, "Load", |app| {
        let mut p = json!({"path": app.dialogs.a.trim()});
        if !app.dialogs.c.trim().is_empty() {
            p["table"] = json!(app.dialogs.c.trim());
        }
        if !app.dialogs.e.trim().is_empty() {
            p["limit"] = json!(parse_whole_number(&app.dialogs.e)?);
        }
        app.run("gpkg.addLayer", p).map(|_| ())
    })
}

/// A source-backed layer to save or discard the edits of, and what changed in it: its table
/// and how many rows are new, changed and deleted (cached until the selection or session changes).
fn source_layer_edits(app: &mut RustGisApp, ui: &mut egui::Ui, prefix: &'static str) {
    if let Err(error) = app.dialogs.source_owner(&app.session, prefix) {
        app.dialogs.list.clear();
        app.dialogs.counted.clear();
        app.dialogs.error = Some(error);
        return;
    }
    let layers: Vec<(u32, u64, String)> = app
        .session
        .map()
        .layers
        .iter()
        .filter(|l| if prefix == "pg" { l.postgis.is_some() } else { l.gpkg.is_some() })
        .map(|l| (l.id, l.instance_id(), l.name.clone()))
        .collect();
    egui::Grid::new(("source_edits", prefix)).num_columns(2).spacing(vec2(10.0, 8.0)).show(ui, |ui| {
        let layer_label = ui.label(tl!("Layer"));
        let selected = layers
            .iter()
            .find(|(id, instance, _)| Some(*id) == app.dialogs.source_layer && Some(*instance) == app.dialogs.source_instance)
            .map(|(id, _, name)| crate::i18n::shaped(&format!("{name} (#{id})")))
            .unwrap_or_else(|| tl!("Choose a layer").to_string());
        let previous = app.dialogs.source_layer.zip(app.dialogs.source_instance);
        let mut selected_instance = previous;
        egui::ComboBox::from_id_salt(("source_edit_layer", prefix))
            .selected_text(selected)
            .width(260.0)
            .show_ui(ui, |ui| {
                for (id, instance, name) in &layers {
                    ui.selectable_value(&mut selected_instance, Some((*id, *instance)), crate::i18n::shaped(&format!("{name} (#{id})")));
                }
            })
            .response
            .labelled_by(layer_label.id);
        if selected_instance != previous {
            app.dialogs.source_layer = selected_instance.map(|(id, _)| id);
            app.dialogs.source_instance = selected_instance.map(|(_, instance)| instance);
            app.dialogs.error = None;
        }
        ui.end_row();
        let counted = app.dialogs.source_layer.map(|id| id.to_string()).unwrap_or_default();
        let invalid = app.dialogs.source_target(&app.session, prefix).err();
        if invalid.is_some()
            || app.dialogs.counted != counted
            || app.dialogs.counted_revision != Some(app.session.revision)
            || app.dialogs.counted_instance != app.dialogs.source_instance
        {
            app.dialogs.counted = counted;
            app.dialogs.counted_instance = app.dialogs.source_instance;
            let result = if let Some(error) = invalid {
                Err(error)
            } else {
                app.run(&format!("{prefix}.pendingEdits"), json!({"layer": app.dialogs.source_layer}))
            };
            app.dialogs.list = match result {
                Ok(v) => {
                    if app.dialogs.error.as_deref().is_some_and(is_source_target_error) {
                        app.dialogs.error = None;
                    }
                    vec![
                        v["table"].as_str().unwrap_or_default().to_string(),
                        v["inserts"].to_string(),
                        v["updates"].to_string(),
                        v["deletes"].to_string(),
                        v["file"].as_str().unwrap_or_default().to_string(),
                    ]
                }
                Err(e) => {
                    app.dialogs.error = Some(e);
                    Vec::new()
                }
            };
            app.dialogs.counted_revision = Some(app.session.revision);
        }
        let shown = app.dialogs.list.clone();
        if let Some(file) = shown.get(4).filter(|file| !file.is_empty()) {
            ui.label(tl!("File"));
            ui.label(egui::RichText::new(file).strong());
            ui.end_row();
        }
        for (label, value) in [
            (tl!("Table"), shown.first()),
            (tl!("New rows"), shown.get(1)),
            (tl!("Changed rows"), shown.get(2)),
            (tl!("Deleted rows"), shown.get(3)),
        ] {
            ui.label(label);
            ui.label(egui::RichText::new(value.cloned().unwrap_or_default()).strong());
            ui.end_row();
        }
    });
}

/// Save PostGIS Edits: a PostGIS layer's edits written to its table in one transaction, or none
/// of them when a row changed there since.
fn pg_save(app: &mut RustGisApp, ui: &mut egui::Ui) -> bool {
    ui.label(egui::RichText::new(tl!("Saves the layer's edits to its table in one transaction. When a row you changed or deleted was changed or deleted in the database since it was loaded, or a new row's key is taken, nothing is saved and the rows are listed.")).weak());
    source_layer_edits(app, ui, "pg");
    buttons(app, ui, "Save", |app| {
        let id = app.dialogs.source_target(&app.session, "pg")?;
        let r = app.run("pg.saveEdits", json!({"layer": id})).map(|_| ());
        // Counted again, whatever happened.
        app.dialogs.counted.clear();
        r
    })
}

/// Discard PostGIS Edits: a PostGIS layer's rows loaded again as they are in the database.
fn pg_discard(app: &mut RustGisApp, ui: &mut egui::Ui) -> bool {
    ui.label(egui::RichText::new(tl!("Loads the layer's rows again as they are in the database now. Its edits that weren't saved are dropped (Undo brings them back).")).weak());
    source_layer_edits(app, ui, "pg");
    buttons(app, ui, "Discard", |app| {
        let id = app.dialogs.source_target(&app.session, "pg")?;
        app.run("pg.discardEdits", json!({"layer": id})).map(|_| ())
    })
}

/// Save a GeoPackage layer's edits to its table in one transaction.
fn gpkg_save(app: &mut RustGisApp, ui: &mut egui::Ui) -> bool {
    ui.label(egui::RichText::new(tl!("Saves the layer's edits to its table in the GeoPackage file in one transaction. When a row you changed or deleted was changed or deleted in the file since it was loaded, nothing is saved and the rows are listed. Saving the project keeps edits in the project only; exporting writes a new file.")).weak());
    source_layer_edits(app, ui, "gpkg");
    buttons(app, ui, "Save", |app| {
        let id = app.dialogs.source_target(&app.session, "gpkg")?;
        let r = app.run("gpkg.saveEdits", json!({"layer": id})).map(|_| ());
        app.dialogs.counted.clear();
        r
    })
}

/// Reload a GeoPackage layer's rows as they are in the file.
fn gpkg_discard(app: &mut RustGisApp, ui: &mut egui::Ui) -> bool {
    ui.label(
        egui::RichText::new(tl!(
            "Loads the layer's rows again as they are in the file now. Its edits that weren't saved are dropped (Undo brings them back)."
        ))
        .weak(),
    );
    source_layer_edits(app, ui, "gpkg");
    buttons(app, ui, "Discard", |app| {
        let id = app.dialogs.source_target(&app.session, "gpkg")?;
        app.run("gpkg.discardEdits", json!({"layer": id})).map(|_| ())
    })
}

/// Picking a local file replaces the address just like typing one, including on an Add retry.
#[cfg(not(target_arch = "wasm32"))]
fn set_tile_file(app: &mut RustGisApp, mode: &'static str, path: String) {
    app.dialogs.mode = mode;
    app.dialogs.text = path;
    app.dialogs.connection = None;
    app.dialogs.move_token = Default::default();
}

/// Picks a PMTiles or MBTiles archive for Add Tile Layer.
#[cfg(not(target_arch = "wasm32"))]
fn pick_tile_archive(app: &mut RustGisApp) {
    let opened = app.dialogs.opened;
    let _ = app.ask_open_file(None, &["pmtiles", "mbtiles"], Some(tl!("Tile archive")), move |app, picked| {
        if let Some(path) = picked {
            if app.dialogs.open != Some("addTiles") || app.dialogs.opened != opened {
                crate::stale_pick(app, crate::tl!("the dialog"));
                return Ok(Value::Null);
            }
            let mode = if path.to_ascii_lowercase().ends_with(".mbtiles") { "mbtiles" } else { "pmtiles" };
            set_tile_file(app, mode, path);
        }
        Ok(Value::Null)
    });
}

/// Picks a saved MapLibre style file for Add Tile Layer.
#[cfg(not(target_arch = "wasm32"))]
fn pick_style_file(app: &mut RustGisApp) {
    let opened = app.dialogs.opened;
    let _ = app.ask_open_file(None, &["json"], Some(tl!("MapLibre style")), move |app, picked| {
        if let Some(path) = picked {
            if app.dialogs.open != Some("addTiles") || app.dialogs.opened != opened {
                crate::stale_pick(app, crate::tl!("the dialog"));
                return Ok(Value::Null);
            }
            set_tile_file(app, "style", path);
        }
        Ok(Value::Null)
    });
}

/// Add Tile Layer: an XYZ/TMS/WMS template, vector tiles or a MapLibre style by address.
fn add_tiles(app: &mut RustGisApp, ui: &mut egui::Ui) -> bool {
    use rustgis_engine::map::TileKind;
    ui.label(egui::RichText::new(tl!("A tile service's address: raster tiles with {z}/{x}/{y} (or {-y}, {q}, {bbox-epsg-3857} for WMS), vector tiles (.pbf) or TileJSON, a MapLibre style (a web address, or a .json file on this computer), a PMTiles archive (a web address, or a file on this computer), or an MBTiles file on this computer.")).weak());
    egui::Grid::new("tiles").num_columns(2).spacing(vec2(10.0, 8.0)).show(ui, |ui| {
        ui.label(tl!("Address"));
        ui.horizontal(|ui| {
            let edit = ui.add(
                crate::move_token::address_box(app)
                    .hint_text("https://tile.openstreetmap.org/{z}/{x}/{y}.png")
                    .desired_width(if cfg!(target_arch = "wasm32") { 400.0 } else { 320.0 }),
            );
            if edit.changed() {
                app.dialogs.move_token = Default::default();
                app.dialogs.connection = None;
            }
            focus_dialog_box(app, ui, edit.id);
            // A PMTiles or MBTiles file on this computer (the web app reads PMTiles archives from
            // web addresses, and MBTiles files through Add Data).
            #[cfg(not(target_arch = "wasm32"))]
            if ui.button(tl!("Tile Archive File…")).clicked() {
                pick_tile_archive(app);
            }
            // A MapLibre style saved on this computer, such as one exported from a style editor
            // (#2388): its tiles still come from the web addresses it names.
            #[cfg(not(target_arch = "wasm32"))]
            if ui.button(tl!("Style File…")).on_hover_text(tl!("A MapLibre style (.json) on this computer.")).clicked() {
                pick_style_file(app);
            }
        });
        ui.end_row();
        let input_label = ui.label(tl!("Type"));
        let guessed = TileKind::guess(app.dialogs.text.trim());
        let shown = match app.dialogs.mode {
            "auto" | "new" => crate::i18n::fmt("Automatic ({kind})", &[("kind", tl_raw!(guessed.label()))]),
            code => TileKind::from_code(code).map(|k| tl!(k.label()).to_string()).unwrap_or_default(),
        };
        egui::ComboBox::from_id_salt("tiles_kind")
            .selected_text(shown)
            .width(260.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut app.dialogs.mode, "auto", tl!("Automatic"));
                for k in TileKind::ALL {
                    ui.selectable_value(&mut app.dialogs.mode, k.code(), tl!(k.label()));
                }
            })
            .response
            .labelled_by(input_label.id);
        ui.end_row();
        if TileKind::from_code(app.dialogs.mode).unwrap_or(guessed) == TileKind::PmTiles && !app.dialogs.flag {
            let choices = [
                ("", tl!("Automatic")),
                ("light", tl!("Light")),
                ("dark", tl!("Dark")),
                ("white", tl!("White")),
                ("grayscale", tl!("Grayscale")),
                ("black", tl!("Black")),
            ];
            let selected = &mut app.dialogs.tile_flavour;
            let label = ui.label(tl!("Protomaps basemap"));
            let shown: &str = choices.iter().find(|(code, _)| code == selected).map_or("", |(_, text)| text);
            egui::ComboBox::from_id_salt("tile_flavour")
                .selected_text(shown)
                .width(260.0)
                .show_ui(ui, |ui| {
                    for (code, text) in choices {
                        ui.selectable_value(selected, code, text);
                    }
                })
                .response
                .labelled_by(label.id)
                .on_hover_text(tl!("Use a flavour for Protomaps vector tiles. Leave Automatic for pictures and other schemas."));
            ui.end_row();
        } else {
            app.dialogs.tile_flavour = "";
        }
        let input_label = ui.label(tl!("Name"));
        ui.add(egui::TextEdit::singleline(&mut app.dialogs.a).hint_text(tl!("from the address")).desired_width(400.0))
            .labelled_by(input_label.id);
        ui.end_row();
        let input_label = ui.label(tl!("Attribution"));
        ui.add(egui::TextEdit::singleline(&mut app.dialogs.b).hint_text("© OpenStreetMap contributors").desired_width(400.0))
            .labelled_by(input_label.id);
        ui.end_row();
        // Not drawn zoomed out past it, such as a city's basemap from zoom 12 up (#4088).
        let input_label = ui.label(tl!("Minimum zoom"));
        ui.add(egui::TextEdit::singleline(&mut app.dialogs.d).hint_text("0").desired_width(60.0)).labelled_by(input_label.id);
        ui.end_row();
        let input_label = ui.label(tl!("Maximum zoom"));
        ui.add(egui::TextEdit::singleline(&mut app.dialogs.c).hint_text(tl!("from the service")).desired_width(60.0))
            .labelled_by(input_label.id);
        ui.end_row();
    });
    ui.checkbox(
        &mut app.dialogs.flag,
        tl!("Overlay (on top of the map's layers, such as labels, roads or a WMS layer; otherwise a basemap under them)"),
    );
    crate::move_token::offer(app, ui);
    let label = if app.dialogs.move_token.enabled { "Move and Add" } else { "Add" };
    let ctx = ui.ctx().clone();
    buttons(app, ui, label, |app| {
        let mut p = json!({"url": app.dialogs.text.trim(), "overlay": app.dialogs.flag});
        if !app.dialogs.flag && !app.dialogs.tile_flavour.is_empty() {
            p["flavour"] = json!(app.dialogs.tile_flavour);
        }
        if !matches!(app.dialogs.mode, "auto" | "new") {
            p["kind"] = json!(app.dialogs.mode);
        }
        for (key, v) in [("name", &app.dialogs.a), ("attribution", &app.dialogs.b)] {
            if !v.trim().is_empty() {
                p[key] = json!(v.trim());
            }
        }
        // What is typed is refused unless it's a zoom level, rather than fitted to one as
        // map.addTiles fits a QGIS project's or a service's (#4088).
        for (key, text, what) in [("minZoom", &app.dialogs.d, "Minimum zoom"), ("maxZoom", &app.dialogs.c, "Maximum zoom")] {
            if let Some(z) = parse_number_field(text, what)? {
                let max = f64::from(rustgis_engine::map::tiles::MAX_ZOOM);
                if z.fract() != 0.0 || !(0.0..=max).contains(&z) {
                    return Err(crate::i18n::fmt(
                        "{what} is a whole number from 0 to {max}",
                        &[("what", tl_raw!(what)), ("max", &max.to_string())],
                    ));
                }
                p[key] = json!(z);
            }
        }
        crate::move_token::prepare(app, &ctx, &mut p)?;
        app.run("map.addTiles", p).map(|_| ())
    })
}

/// Parses a dialog's optional number field.
///
/// Args:
///     text: What was typed; surrounding spaces are ignored.
///     what: The field's English name, translated in the message.
///
/// Returns:
///     `None` for an empty field, the number for a finite one, or "{what} must be a number".
fn parse_number_field(text: &str, what: &str) -> Result<Option<f64>, String> {
    let s = text.trim();
    if s.is_empty() {
        return Ok(None);
    }
    s.parse::<f64>()
        .ok()
        .filter(|z| z.is_finite())
        .map(Some)
        .ok_or_else(|| crate::i18n::fmt("{what} must be a number", &[("what", tl_raw!(what))]))
}

/// A dialog's multi-line text box. [`buttons`] takes Enter to confirm the dialog, so only
/// Shift+Enter breaks a line here: a plain Enter would also add one where the cursor is, in the
/// same frame (egui's default, which also takes Shift+Enter).
pub(crate) fn text_box(text: &mut String) -> egui::TextEdit<'_> {
    let new_line = egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, egui::Key::Enter);
    egui::TextEdit::multiline(text).return_key(new_line)
}

/// The dialogs whose OK button takes the focus as they open, as they have no box for it.
const NO_BOX: [&str; 6] = ["exportLayer", "exportTable", "pgSave", "pgDiscard", "gpkgSave", "gpkgDiscard"];

/// OK/Cancel row; returns true when the dialog should close.
pub(crate) fn buttons(app: &mut RustGisApp, ui: &mut egui::Ui, ok: &str, f: impl FnOnce(&mut RustGisApp) -> Result<(), String>) -> bool {
    buttons_enabled(app, ui, ok, true, f)
}

/// OK/Cancel row whose submit can be disabled without disabling Cancel.
pub(crate) fn buttons_enabled(
    app: &mut RustGisApp,
    ui: &mut egui::Ui,
    ok: &str,
    enabled: bool,
    f: impl FnOnce(&mut RustGisApp) -> Result<(), String>,
) -> bool {
    buttons_with_enter(app, ui, ok, enabled, true, f)
}

/// OK/Cancel row where Enter submission can be suppressed when a child field (such as a CRS input)
/// consumes Enter to commit its own edit.
fn buttons_with_enter(
    app: &mut RustGisApp,
    ui: &mut egui::Ui,
    ok: &str,
    enabled: bool,
    allow_enter: bool,
    f: impl FnOnce(&mut RustGisApp) -> Result<(), String>,
) -> bool {
    let mut close = false;
    let enter = allow_enter && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift) && enter_is_the_dialogs(ui);
    ui.add_space(4.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
        let t = Tokens::get(ui.ctx());
        let submit = ui.add_enabled_ui(enabled, |ui| crate::widgets::dialog_button(ui, tl!(ok), Some(t.accent), vec2(84.0, 28.0))).inner;
        // These open with no box to type in: their button takes the focus, or Backspace and
        // Delete would remove the layer picked in the list behind (#6053).
        // Not one of them while it shows a box (Export's table name in an existing GeoPackage or in
        // PostGIS).
        let export_table_name = matches!(app.dialogs.open, Some("exportLayer" | "exportTable"))
            && app.services.download.is_none()
            && (app.dialogs.mode == POSTGIS || (app.dialogs.mode == "gpkg" && !matches!(app.dialogs.gpkg_mode, "" | "newFile")));
        if enabled && !export_table_name && app.dialogs.open.is_some_and(|which| NO_BOX.contains(&which)) {
            focus_dialog_box(app, ui, submit.id);
        }
        if enabled && (submit.clicked() || enter) {
            match f(app) {
                Ok(()) => close = true,
                Err(e) => {
                    app.dialogs.error = Some(e);
                    // Enter or the click took the focus: the next key is for the name, not the pane
                    // behind. `focus_dialog_box` asks again if a pane drawn later takes it off.
                    if let Some(name) = app.dialogs.dialog_box {
                        app.dialogs.ask_focus = true;
                        ui.memory_mut(|m| m.request_focus(name));
                    }
                }
            }
        }
        if crate::widgets::dialog_button(ui, tl!("Cancel"), None, vec2(84.0, 28.0)).clicked() {
            close = true;
        }
    });
    close
}

/// Whether an Enter pressed this frame is the dialog's (drawn in `ui`) to run it: nothing had the
/// keyboard focus as the frame began, or one of the dialog's own text boxes had it (#2599). Enter
/// on a focused button, drop-down or check box is that widget's click (egui takes it so), so
/// Cancel cancels and a field button adds its field without the dialog running too; nor does a
/// box in another pane (dialogs aren't modal) run it. The focus as the frame began, not now: a
/// one-line box gives it up in the frame it takes Enter, before this runs, and a Shift+Tab into a
/// box moves it only as the next frame begins.
fn enter_is_the_dialogs(ui: &egui::Ui) -> bool {
    let ctx = ui.ctx();
    // None only before the recorder's first pass (the app's first frame): no Enter of the dialog's
    // then, as the focus it began with isn't known.
    let Some(FocusAtStart(start)) = ctx.data(|d| d.get_temp::<FocusAtStart>(focus_at_start_key())) else { return false };
    let Some(id) = start else { return true };
    egui::text_edit::TextEditState::load(ctx, id).is_some() && ctx.read_response(id).is_some_and(|r| r.layer_id == ui.layer_id())
}

/// The widget that had the keyboard focus as the pass began, before any widget took its keys.
#[derive(Clone, Copy)]
struct FocusAtStart(Option<egui::Id>);

fn focus_at_start_key() -> egui::Id {
    egui::Id::unique("dialog_focus_at_pass_start")
}

/// Sets up [`FocusAtPassStart`], once (until its first pass records, egui adding a plugin type
/// once); it records from the next pass on, as egui takes a pass's plugins as it begins.
fn record_focus_at_pass_start(ctx: &egui::Context) {
    if ctx.data(|d| d.get_temp::<FocusAtStart>(focus_at_start_key())).is_none() {
        ctx.add_plugin(FocusAtPassStart);
    }
}

/// Records [`FocusAtStart`] as every pass begins: egui runs a plugin's `on_begin_pass` after its
/// own focus bookkeeping (a Shift+Tab's move applied), before the pass's widgets.
struct FocusAtPassStart;

impl egui::plugin::Plugin for FocusAtPassStart {
    fn debug_name(&self) -> &'static str {
        "FocusAtPassStart"
    }

    fn on_begin_pass(&mut self, ui: &mut egui::Ui) {
        let focused = ui.ctx().memory(|m| m.focused());
        ui.ctx().data_mut(|d| d.insert_temp(focus_at_start_key(), FocusAtStart(focused)));
    }
}

/// Adds `word` to the end of the clause `text`, set apart from what the clause ends with, so a
/// name typed just before isn't run into it (`nameLIKE`), as the buttons beside a clause do.
pub(crate) fn add_word(text: &mut String, word: &str) {
    if !text.is_empty() && !text.ends_with(char::is_whitespace) && !text.ends_with('(') {
        text.push(' ');
    }
    text.push_str(word);
    // A call left open (`round(`) goes on with its arguments.
    if !word.ends_with('(') {
        text.push(' ');
    }
}

/// The most fields a clause's buttons offer (a wider table is typed).
const MAX_FIELD_CHIPS: usize = 40;

/// Buttons that add one of `fields` (the first [`MAX_FIELD_CHIPS`]), as the expression names it
/// (`"Pop Est"` in quotes), an operator, a function or a variable to the clause `text`: the one
/// row Select By Attributes, the Layer Properties pane's Query tab and a label class's SQL query
/// offer. A field an earlier one shadows (`name` after `Name`: the expression reads the first,
/// letter case aside) gets no button, as the completion list doesn't offer it.
pub(crate) fn field_chips(ui: &mut egui::Ui, fields: &[rustgis_engine::data::Field], text: &mut String) {
    field_chips_with(ui, fields, text, |_| {});
}

/// [`field_chips`] with `first` drawn right after the "Fields:" label, in the row of the buttons
/// (Select By Attributes' Values button). Returns the name of the field whose button was clicked
/// this frame, for what depends on the field last chosen.
pub(crate) fn field_chips_with(
    ui: &mut egui::Ui,
    fields: &[rustgis_engine::data::Field],
    text: &mut String,
    first: impl FnOnce(&mut egui::Ui),
) -> Option<String> {
    let mut clicked = None;
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new(tl!("Fields:")).small().weak());
        first(ui);
        let mut seen = std::collections::HashSet::new();
        for f in fields.iter().filter(|f| seen.insert(f.name.to_ascii_lowercase())).take(MAX_FIELD_CHIPS) {
            if ui.small_button(&f.name).clicked() {
                add_word(text, &crate::exprcomplete::field_ref(&f.name));
                clicked = Some(f.name.clone());
            }
        }
    });
    // Wrapped, as the fields are: a narrow pane (the Query tab) would cut the last ones off.
    ui.horizontal_wrapped(|ui| {
        for op in ["=", "<>", ">", "<", ">=", "<=", "LIKE", "IN", "IS NULL", "AND", "OR", "NOT"] {
            if ui.small_button(op).clicked() {
                add_word(text, op);
            }
        }
        if let Some(word) = crate::exprcomplete::menus(ui) {
            add_word(text, &word);
        }
    });
    clicked
}

fn select_by_attributes(app: &mut RustGisApp, ui: &mut egui::Ui, t: &Tokens) -> bool {
    // Its box follows a new name of the layer, and keeps the last one once the layer is gone.
    let target = app.dialogs.field_target(&app.session).map(|l| (l.id, l.name.clone()));
    if let Some((_, name)) = &target {
        app.dialogs.layer.clone_from(name);
    }
    let held = target.map(|(id, _)| id);
    let layers = numbered_labels(app.session.map().layers.iter().map(|l| (l.id, l.name.as_str())));
    let shown = layers.iter().find(|(id, _)| held == Some(*id)).map(|(_, label)| label.clone());
    let shown = shown.unwrap_or_else(|| crate::i18n::shaped(&app.dialogs.layer));
    let mut picked = None;
    egui::Grid::new("sba").num_columns(2).spacing(vec2(10.0, 8.0)).show(ui, |ui| {
        let input_label = ui.label(tl!("Input Rows"));
        egui::ComboBox::from_id_salt("sba_layer")
            .selected_text(shown)
            .width(260.0)
            .show_ui(ui, |ui| {
                for (id, label) in &layers {
                    if ui.selectable_label(held == Some(*id), label).clicked() {
                        picked = Some(*id);
                    }
                }
            })
            .response
            .labelled_by(input_label.id);
        ui.end_row();
        let input_label = ui.label(tl!("Selection Type"));
        egui::ComboBox::from_id_salt("sba_mode")
            .selected_text(match app.dialogs.mode {
                "add" => tl!("Add To Current Selection"),
                "remove" => tl!("Remove From Current Selection"),
                "subset" => tl!("Select Subset From Current Selection"),
                _ => tl!("New Selection"),
            })
            .width(260.0)
            .show_ui(ui, |ui| {
                for (m, l) in [
                    ("new", tl!("New Selection")),
                    ("add", tl!("Add To Current Selection")),
                    ("remove", tl!("Remove From Current Selection")),
                    ("subset", tl!("Select Subset From Current Selection")),
                ] {
                    ui.selectable_value(&mut app.dialogs.mode, m, l);
                }
            })
            .response
            .labelled_by(input_label.id);
        ui.end_row();
    });
    // A layer just picked is held at once.
    if let Some(l) = picked.and_then(|id| app.session.map().layer(id)) {
        app.dialogs.hold_layer(&app.session, l);
    }
    let input_label = ui.label(egui::RichText::new(tl!("Where")).font(semibold(12.5)));
    // Suggestions as it's typed: the fields, functions, variables and keywords (#1240).
    let ds = app.dialogs.field_target(&app.session).map(|l| &l.dataset);
    let id = egui::Id::unique("sba_where");
    let edit = crate::exprcomplete::expr_edit_lines(ui, id, &mut app.dialogs.text, ds, |text| {
        text_box(text)
            .hint_text(tl!("e.g. pop_est > 100000000 AND continent = 'Asia'"))
            .desired_rows(3)
            .desired_width(f32::INFINITY)
            .font(egui::TextStyle::Monospace)
    })
    .labelled_by(input_label.id);
    // The Values list is of the field last clicked, or typed in the box.
    app.dialogs.values.follow(app.dialogs.field_layer);
    if let Some(ds) = ds.filter(|_| edit.has_focus()) {
        app.dialogs.values.follow_box(ui, id, &app.dialogs.text, ds);
    }
    let fields = ds.map(|d| d.fields.as_slice()).unwrap_or_default();
    let mut picked = None;
    let clicked = field_chips_with(ui, fields, &mut app.dialogs.text, |ui| {
        picked = crate::fieldvalues::button(ui, &mut app.dialogs.values, ds);
    });
    if let Some(field) = clicked {
        app.dialogs.values.choose(&field);
    }
    if let (Some((field, value)), Some(ds)) = (picked, ds) {
        app.dialogs.values.accept(&mut app.dialogs.text, &field, &value, ds);
    }
    crate::fieldvalues::said(ui, &app.dialogs.values);
    // Live validation, once no suggestion is offered: a word still being chosen isn't an error yet.
    let offering = crate::exprcomplete::offering(ui, id);
    // Counted once per clause and set of rows, off the frame (#2946); nothing while a word is
    // still being chosen, nor for an empty clause.
    let dialogs = &mut app.dialogs;
    let shown = dialogs
        .field_target(&app.session)
        .filter(|_| !offering && !dialogs.text.trim().is_empty())
        .map(|l| dialogs.matching.of(ui.ctx(), &dialogs.text, &l.name, &l.dataset, !cfg!(target_arch = "wasm32")));
    match shown {
        Some(crate::matchcount::Shown::Rows(n)) => {
            ui.label(
                egui::RichText::new(crate::i18n::fmt("Valid expression · {n} matching rows", &[("n", &n.to_string())]))
                    .small()
                    .color(t.green),
            );
        }
        Some(crate::matchcount::Shown::Invalid(e)) => {
            crate::diagnosticlog::invalid_expression(ui, &e, t);
        }
        Some(crate::matchcount::Shown::Failed(e)) => {
            ui.label(egui::RichText::new(e).small().color(t.red));
        }
        Some(crate::matchcount::Shown::Counting) => {
            ui.label(egui::RichText::new(tl!("Counting matching rows…")).small().weak());
        }
        None => {}
    }
    focus_dialog_box(app, ui, id);
    buttons(app, ui, "Apply", |app| {
        let p = app.dialogs.on_field(&app.session, json!({"where": app.dialogs.text, "mode": app.dialogs.mode}))?;
        app.run("select.byAttributes", p).map(|_| ())
    })
}

/// Asks for a file to open with the system's dialog, offering `exts` under `label` (and all
/// files); `None` when cancelled.
#[cfg(all(not(target_arch = "wasm32"), not(test)))]
pub fn pick_open(exts: &[&str], label: &str) -> Option<String> {
    let dialog = crate::filedialog::FileDialog::new();
    let dialog = if exts.is_empty() { dialog } else { dialog.add_filter(label, exts) };
    dialog.add_filter("All files", &["*"]).pick_file().map(|p| p.display().to_string())
}

#[cfg(all(not(target_arch = "wasm32"), not(test)))]
pub fn pick_folder() -> Option<String> {
    crate::filedialog::FileDialog::new().pick_folder().map(|p| p.display().to_string())
}

/// Asks where to save, suggesting file `name`, with the system's dialog; `None` when cancelled.
#[cfg(all(not(target_arch = "wasm32"), not(test)))]
pub fn pick_save(name: &str, exts: &[&str], label: &str) -> Option<String> {
    let dialog = crate::filedialog::FileDialog::new().set_file_name(name);
    // No extensions, no filter: a `*` would be taken for one on Windows and macOS.
    let dialog = if exts.is_empty() { dialog } else { dialog.add_filter(label, exts) };
    dialog.save_file().map(|p| p.display().to_string())
}

// Unit tests can't answer the system's file dialogs: a picker answers what the test put in
// `PICKED` instead, once, and is cancelled when it holds nothing.
#[cfg(test)]
thread_local! {
    pub(crate) static PICKED: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// In a unit test: the path the test put in [`PICKED`], or cancelled.
#[cfg(all(not(target_arch = "wasm32"), test))]
pub fn pick_open(_: &[&str], _: &str) -> Option<String> {
    PICKED.with(|p| p.borrow_mut().take())
}

/// In a unit test: the path the test put in [`PICKED`], or cancelled.
#[cfg(all(not(target_arch = "wasm32"), test))]
pub fn pick_folder() -> Option<String> {
    PICKED.with(|p| p.borrow_mut().take())
}

/// In a unit test: the path the test put in [`PICKED`], or cancelled.
#[cfg(all(not(target_arch = "wasm32"), test))]
pub fn pick_save(_: &str, _: &[&str], _: &str) -> Option<String> {
    PICKED.with(|p| p.borrow_mut().take())
}

#[cfg(target_arch = "wasm32")]
pub fn pick_open(_: &[&str], _: &str) -> Option<String> {
    None
}

#[cfg(target_arch = "wasm32")]
#[expect(dead_code, reason = "the browser has no folder picker; kept beside the desktop one")]
pub fn pick_folder() -> Option<String> {
    None
}

#[cfg(target_arch = "wasm32")]
pub fn pick_save(_: &str, _: &[&str], _: &str) -> Option<String> {
    None
}

/// Formats degrees as an integer if whole (e.g. 105°), or with decimal places if fractional (e.g. 105.75°).
pub(crate) fn format_degrees(deg: f64) -> String {
    if (deg - deg.round()).abs() < 1e-6 { format!("{:.0}°", deg) } else { format!("{deg}°") }
}

/// The chosen preset's parameters (opengeos/RustGIS#517): the central meridian, and a conic's
/// standard parallels, each written back into the chosen code. Nothing for a preset without any.
pub(crate) fn preset_fields(ui: &mut egui::Ui, text: &mut String) {
    use rustgis_engine::map::projection::{VN2000_UI_PROVINCES, parse_preset, preset_code, preset_params, preset_value};
    // A province typed by name is already the preset (`typed_crs`), and `vn2000:hanoi` is one too.
    let Ok(Some((id, params))) = parse_preset(text) else { return };
    let takes = preset_params(id);
    if takes.is_empty() {
        return;
    }
    let mut next = params.clone();
    if id == "vn2000tm3" {
        let default_lon = preset_value(id, "lon_0").unwrap_or(105.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(tl!("Provinces:")).weak());
            for &(p_name, lon) in VN2000_UI_PROVINCES {
                let label = crate::i18n::fmt("{name} ({lon})", &[("name", p_name), ("lon", &format_degrees(lon))]);
                if ui.small_button(&label).clicked() {
                    next.retain(|(k, _)| *k != "lon_0");
                    if (lon - default_lon).abs() > 1e-6 {
                        next.push(("lon_0", lon));
                    }
                }
            }
        });
        ui.add_space(2.0);
    }
    egui::Grid::new("preset_params").num_columns(2).spacing(vec2(10.0, 6.0)).show(ui, |ui| {
        for p in takes {
            let label = match p.key {
                "lon_0" => tl!("Central meridian"),
                "lat_1" => tl!("First standard parallel"),
                _ => tl!("Second standard parallel"),
            };
            let input_label = ui.label(label);
            let mut v = params.iter().find(|(k, _)| *k == p.key).map(|(_, v)| *v).or_else(|| preset_value(id, p.key)).unwrap_or(0.0);
            let r = ui
                .add(egui::DragValue::new(&mut v).range(p.min..=p.max).speed(0.5).max_decimals(4).suffix("°"))
                .labelled_by(input_label.id);
            r.widget_info(|| egui::WidgetInfo { label: Some(label.to_string()), ..egui::WidgetInfo::drag_value(true, v) });
            if r.changed() {
                next.retain(|(k, _)| *k != p.key);
                // To the 4 decimals shown, so no float noise from a drag reaches the code.
                next.push((p.key, (v * 1e4).round() / 1e4));
            }
            ui.end_row();
        }
    });
    if next != params {
        // As the map will write it: in the preset's order, without the preset's own values.
        let next: Vec<(&str, f64)> = takes
            .iter()
            .filter_map(|p| next.iter().find(|(k, _)| *k == p.key))
            .filter(|(k, v)| preset_value(id, k) != Some(*v))
            .copied()
            .collect();
        *text = preset_code(id, &next);
    }
    ui.add_space(4.0);
}

/// A typed coordinate system code: `ESRI:102033` or `Epsg: 3035` as it is (`lookup` reads the
/// prefix in any case and spacing), a bare number as `Crs::parse` reads it (EPSG's, or ESRI's for
/// one EPSG lacks and ESRI has, such as `102033`), or a Vietnamese province with
/// the `vn2000:` prefix (`vn2000:hanoi`); a bare name such as `hue` is not taken for one.
pub(crate) fn typed_crs(text: &str) -> String {
    let text = text.trim();
    if text.starts_with(|c: char| c.is_ascii_digit()) {
        let number = text.bytes().all(|b| b.is_ascii_digit()).then(|| text.parse::<u32>().ok()).flatten();
        match number {
            Some(n) if rustgis_engine::data::raster::crs::bare_number_is_esri(n) => format!("ESRI:{n}"),
            _ => format!("EPSG:{text}"),
        }
    } else if let Some(lon) = rustgis_engine::map::projection::resolve_vn2000_alias(text) {
        format!("vn2000tm3 +lon_0={lon}")
    } else {
        text.to_string()
    }
}

/// What a coordinate system is: its kind, area of use, definition and epsg.io page.
pub(crate) fn crs_details(ui: &mut egui::Ui, chosen: &str, current: &str, t: &Tokens) {
    use rustgis_engine::map::projection::{Domain, Projector, lookup};
    let projection = match rustgis_engine::map::Projection::from_code(chosen) {
        Ok(p) => p,
        Err(e) => {
            ui.label(egui::RichText::new(e).color(t.red));
            return;
        }
    };
    let code = projection.code();
    ui.label(egui::RichText::new(tl!(projection.label().as_str())).font(crate::theme::semibold(14.0)));
    // A code is named as the catalog names it: `CH1903+ / LV95` under `EPSG:2056`.
    if let Some(name) = rustgis_engine::data::raster::crs_search::name_of(&code).filter(|n| *n != projection.label()) {
        ui.label(egui::RichText::new(name).size(13.0));
    }
    if code == current {
        ui.label(egui::RichText::new(tl!("In use")).size(11.0).color(t.accent_text));
    }
    let lower = code.to_ascii_lowercase();
    let epsg = lower.strip_prefix("epsg:").or_else(|| lower.strip_prefix("esri:")).map(str::to_string);
    // A preset with parameters is described as its preset, without the page of its standard form.
    let preset = rustgis_engine::map::projection::parse_preset(&code).ok().flatten();
    let tuned = preset.as_ref().is_some_and(|(_, p)| !p.is_empty());
    let (kind, page): (&str, Option<String>) = match preset.map_or(code.as_str(), |(id, _)| id) {
        "mercator" => (tl!("World, conformal: the usual web map; areas grow towards the poles."), Some("3857".into())),
        "globe" => (tl!("A 3D globe seen from space."), None),
        "equirectangular" => (tl!("World, cylindrical: equal steps of longitude and latitude."), Some("4087".into())),
        "miller" => (tl!("World, cylindrical: a compromise between Mercator and equal steps."), Some("54003".into())),
        "mollweide" => (tl!("World, equal-area: true sizes, shapes bend towards the edges."), Some("54009".into())),
        "cylindricalEqualArea" => (tl!("World, equal-area, cylindrical: true sizes, flattened near the poles."), Some("54034".into())),
        "robinson" => (tl!("World, compromise: neither equal-area nor conformal, balanced for wall maps."), Some("54030".into())),
        "equalEarth" => (tl!("World, equal-area: true sizes with a Robinson-like look."), Some("8857".into())),
        "naturalEarth" => (tl!("World, compromise: rounded corners, gentle shapes near the poles."), None),
        "winkelTripel" => (tl!("World, compromise: low overall distortion, used for world atlases."), Some("54042".into())),
        "eckertIV" => (tl!("World, equal-area: true sizes with rounded poles."), Some("54012".into())),
        "northPolar" => (tl!("Polar, conformal: the Arctic and the northern lands."), None),
        "southPolar" => (tl!("Polar, conformal: Antarctica and the Southern Ocean."), Some("3031".into())),
        "europeEqualArea" => (tl!("Regional, equal-area: the European standard for statistics."), Some("3035".into())),
        "usaAlbers" => (tl!("Regional, equal-area: the contiguous United States."), Some("5070".into())),
        "albers" => {
            (tl!("Conic, equal-area: true sizes across a mid-latitude region; set its meridian and parallels to the region."), None)
        }
        "lambertConformal" => {
            (tl!("Conic, conformal: true shapes across a mid-latitude region; set its meridian and parallels to the region."), None)
        }
        "vn2000tm3" => (
            tl!(
                "Vietnam national coordinate system (VN-2000) using 3-degree Transverse Mercator with a 7-parameter Helmert shift to WGS 84."
            ),
            Some("5897".into()),
        ),
        "vn2000Utm48" => {
            (tl!("Vietnam national coordinate system (VN-2000) UTM zone 48N (102°E–108°E, central meridian 105°E)."), Some("3405".into()))
        }
        "vn2000Utm49" => {
            (tl!("Vietnam national coordinate system (VN-2000) UTM zone 49N (108°E–114°E, central meridian 111°E)."), Some("3406".into()))
        }
        _ => (tl!("A projected coordinate system."), epsg.clone()),
    };
    let page = page.filter(|_| !tuned);
    ui.label(kind);
    if let Ok(p) = Projector::new(&code) {
        let area = match p.domain() {
            Domain::World => tl!("Area of use: the whole world").to_string(),
            Domain::Box(e) => crate::i18n::fmt(
                "Area of use: longitude {w}° to {e}°, latitude {s}° to {n}°",
                &[
                    ("w", &format!("{:.0}", e.min_x)),
                    ("e", &format!("{:.0}", e.max_x)),
                    ("s", &format!("{:.0}", e.min_y)),
                    ("n", &format!("{:.0}", e.max_y)),
                ],
            ),
            Domain::Cap { center, radius } => crate::i18n::fmt(
                "Area of use: within {r}° of {lon}°, {lat}°",
                &[("r", &format!("{radius:.0}")), ("lon", &format!("{:.0}", center.x)), ("lat", &format!("{:.0}", center.y))],
            ),
            Domain::Band { lon0, half } => crate::i18n::fmt(
                "Area of use: within {r}° of the {lon}° meridian",
                &[("r", &format!("{half:.0}")), ("lon", &format!("{lon0:.0}"))],
            ),
        };
        ui.label(egui::RichText::new(area).size(11.5).color(t.text_dim));
    }
    if let Ok((def, _)) = lookup(&code) {
        ui.add_space(4.0);
        ui.label(egui::RichText::new(tl!("PROJ definition")).size(11.0).color(t.text_dim));
        ui.add(egui::Label::new(egui::RichText::new(def).monospace().size(10.5)).wrap());
    }
    if let Some(n) = page {
        ui.add_space(4.0);
        // ESRI codes, and the five-digit codes from 53000 up the presets link to, are Esri's.
        let esri = lower.starts_with("esri:") || (n.len() == 5 && n.starts_with('5'));
        let prefix = if esri { "ESRI" } else { "EPSG" };
        let text = crate::i18n::fmt("Open {code} on epsg.io", &[("code", &format!("{prefix}:{n}"))]);
        // epsg.io's pages carry no authority: an ESRI number that is also an EPSG code (ESRI:31491,
        // a Germany zone) goes to its search instead, which tells the two apart.
        let shared = lower.starts_with("esri:") && lookup(&format!("EPSG:{n}")).is_ok();
        let url = if shared { format!("https://epsg.io/?q=ESRI:{n}") } else { format!("https://epsg.io/{n}") };
        // In the browser build the link must not replace the app (and the map) in its tab.
        ui.add(egui::Hyperlink::from_label_and_url(text, url).open_in_new_tab(true));
    }
}

/// A scale box's text as the command reads it: commas that group thousands (`50,000`,
/// `1,000,000.5`) taken out, any other comma (a decimal comma, `1,5`) left in, so the command
/// refuses it rather than reading `15`.
fn scale_text(text: &str) -> String {
    let text = text.trim();
    let whole = text.split_once('.').map_or(text, |(w, _)| w);
    let grouped = whole.contains(',') && {
        let mut groups = whole.split(',');
        let first = groups.next().unwrap_or("");
        (1..=3).contains(&first.len())
            && first.chars().all(|c| c.is_ascii_digit())
            && groups.all(|g| g.len() == 3 && g.chars().all(|c| c.is_ascii_digit()))
    };
    let decimals = text.split_once('.').is_none_or(|(_, d)| !d.contains(','));
    if grouped && decimals { text.replace(',', "") } else { text.to_string() }
}

/// The columns a name-based edit can reach. Keep both the initial choice and the picker in
/// step with the command's case-insensitive lookup, including duplicate names in imported data.
fn calculation_fields(dataset: &rustgis_engine::data::Dataset) -> impl Iterator<Item = &rustgis_engine::data::Field> {
    dataset.fields.iter().enumerate().filter(|(i, field)| dataset.field_index(&field.name) == Some(*i)).map(|(_, field)| field)
}

/// The rows a Calculate Field preview shows.
const PREVIEW_ROWS: usize = 3;

/// Calculate Field's preview line: each row's value as the field would hold it, its text cut at
/// forty characters and with no line break of its own, with what writing it loses and what the
/// layer's checks would refuse it with, also on one line (`Preview: 2 (fraction dropped) · 4`).
/// The line wraps in the dialog rather than cut a loss off.
fn calculation_preview(rows: &[rustgis_engine::cmd::edit::CalculationPreview]) -> String {
    use rustgis_engine::cmd::edit::PreviewLoss;
    use std::fmt::Write as _;
    const LONGEST: usize = 40;
    /// A refusal quotes a value and may give a rule's expression: room for both, still one line.
    /// Past it, a refusal is cut in its middle (`refusal_line`).
    const LONGEST_REFUSAL: usize = 120;
    /// Text on one line, written no further than one character past its cut.
    struct OneLine {
        text: String,
        written: usize,
        longest: usize,
    }
    impl std::fmt::Write for OneLine {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            for c in s.chars() {
                if self.written > self.longest {
                    return Err(std::fmt::Error);
                }
                self.text.push(if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') { ' ' } else { c });
                self.written += 1;
            }
            Ok(())
        }
    }
    /// `text` on one line, cut at `longest` characters.
    fn one_line(text: impl std::fmt::Display, longest: usize) -> String {
        let mut line = OneLine { text: String::new(), written: 0, longest };
        // An error only stops the writing past the cut.
        let _ = write!(line, "{text}");
        let mut text = line.text;
        if let Some((cut, _)) = text.char_indices().nth(longest) {
            text.truncate(cut);
            text.push('…');
        }
        text
    }
    /// `why` on one line, a long one cut in its middle: a refusal quotes the value first and names
    /// the check that refuses it last, and both stay (#2837).
    fn refusal_line(why: &str) -> String {
        let line = one_line(why, usize::MAX);
        let count = line.chars().count();
        if count <= LONGEST_REFUSAL {
            return line;
        }
        let head = LONGEST_REFUSAL / 3;
        let tail = LONGEST_REFUSAL - head - 1;
        let start: String = line.chars().take(head).collect();
        let end: String = line.chars().skip(count - tail).collect();
        format!("{start}…{end}")
    }
    let values: Vec<String> = rows
        .iter()
        .map(|p| {
            let value = one_line(&p.value, LONGEST);
            // In logical order: the line as a whole is put in display form once, below.
            let loss = p.lost.map(|lost| match lost {
                PreviewLoss::Fraction => tl_raw!("fraction dropped"),
                PreviewLoss::Range => tl_raw!("past the 64-bit integer range"),
                PreviewLoss::NotANumber => tl_raw!("not a number"),
                PreviewLoss::NotFinite => tl_raw!("not a finite number"),
                PreviewLoss::Time => tl_raw!("time dropped"),
                PreviewLoss::Rounded => tl_raw!("rounded"),
                PreviewLoss::Unheld => tl_raw!("not a value the field holds"),
                // The phrases the run's notices give for the same errors.
                PreviewLoss::Error(fault) => tl_raw!(fault.describe()),
            });
            let shown = match loss {
                Some(loss) => crate::i18n::fmt_raw("{value} ({loss})", &[("value", &value), ("loss", loss)]),
                None => value,
            };
            // The check that would refuse the edit, in the run's words (#2837).
            match &p.refused {
                Some(why) => crate::i18n::fmt_raw("{value} (refused: {why})", &[("value", &shown), ("why", &refusal_line(why))]),
                None => shown,
            }
        })
        .collect();
    crate::i18n::fmt("Preview: {values}", &[("values", &values.join(" · "))])
}

/// Puts List Tables' answer for the file at `path` in the dialog: its tables, or why there are none.
fn tables_listed(app: &mut RustGisApp, path: &str, listed: Result<Value, String>) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        app.dialogs.listing = None;
    }
    match listed {
        Ok(v) => {
            app.dialogs.list = v["layers"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)).collect();
            // A GeoPackage's attribute and raster tables are listed too, but only its feature
            // tables are edited (`gpkg.addLayer`).
            #[cfg(not(target_arch = "wasm32"))]
            if rustgis_engine::data::raster::is_gpkg_name(path)
                && let Ok(features) = rustgis_engine::data::source::layers(std::path::Path::new(path))
            {
                app.dialogs.list.retain(|t| features.contains(t));
            }
            app.dialogs.listed = Some(path.to_string());
            app.dialogs.error = None;
            app.dialogs.info = Some(crate::i18n::fmt("{n} tables with geometry", &[("n", &app.dialogs.list.len().to_string())]));
        }
        Err(e) => {
            app.dialogs.listed = None;
            app.dialogs.list.clear();
            app.dialogs.c.clear();
            app.dialogs.info = None;
            app.dialogs.error = Some(e);
        }
    }
}

/// List Tables' answer for a package, once it has landed off the frame (#4650): the answer to
/// the latest listing asked for ([`Dialogs::listing`]), put in the dialog only when it still
/// matches the current path.
#[cfg(not(target_arch = "wasm32"))]
fn tables_landed(app: &mut RustGisApp) {
    let Some((path, slot)) = &app.dialogs.listing else { return };
    if path != app.dialogs.a.trim() {
        app.dialogs.listing = None;
        return;
    }
    let Some(landed) = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() else { return };
    let Some((path, _)) = app.dialogs.listing.take() else { return };
    let listed = match landed {
        crate::Landed::Ran(listed) => listed,
        crate::Landed::NotRun(why) => Err(why),
    };
    tables_listed(app, &path, listed);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Edit GeoPackage Table's List Tables offers the tables it can load: feature tables, not the
    /// attribute tables Add Data adds (#6072).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn list_tables_for_editing_offers_feature_tables_only() {
        use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value, io, raster::Crs, source::gpkg};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixed.gpkg");
        for (name, geometry) in [("places", Some(Geometry::Point(Coord::new(1.0, 2.0)))), ("owners", None)] {
            let kind = if geometry.is_some() { GeometryType::Point } else { GeometryType::None };
            let mut ds = Dataset::new(name, kind, vec![Field::new("n", FieldType::Integer)]);
            ds.push(geometry, vec![Value::Int(1)]);
            let target = io::GpkgTable { mode: io::GpkgMode::AddTable, name: Some(name.into()) };
            gpkg::write_table_in(&ds, &path, Crs::LonLat, &target).unwrap();
        }
        let path = path.display().to_string();
        let mut app = RustGisApp::with_sample();
        let listed = app.run("info.fileLayers", json!({"path": path}));
        assert_eq!(listed.as_ref().unwrap()["layers"], json!(["owners", "places"]));
        app.dialogs.a = path.clone();
        tables_listed(&mut app, &path, listed);
        assert_eq!(app.dialogs.list, ["places"]);
        assert_eq!(app.dialogs.info.as_deref(), Some("1 tables with geometry"));
    }

    /// List Tables' package listing lands off the frame (#4650): it fills the list for the package
    /// it was asked for, says why when it failed, and an older listing's answer is dropped when a
    /// newer package, a synchronous file listing, or a path edit supersedes it.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn list_tables_fills_its_list_when_a_package_listing_lands() {
        let landed = |slot: &crate::Slot<crate::Landed>, l: crate::Landed| *slot.lock().unwrap() = Some(l);
        let mut app = RustGisApp::with_sample();
        let (first, second): (crate::Slot<crate::Landed>, crate::Slot<crate::Landed>) = Default::default();
        app.dialogs.a = "/data/A.lpkx".into();
        app.dialogs.listing = Some(("/data/A.lpkx".into(), first.clone()));
        // B asked for while A is still being listed: A's answer, landing first, isn't B's.
        app.dialogs.a = "/data/B.lpkx".into();
        app.dialogs.listing = Some(("/data/B.lpkx".into(), second.clone()));
        landed(&first, crate::Landed::Ran(Ok(json!({"layers": ["a/one.shp"]}))));
        tables_landed(&mut app);
        assert!(app.dialogs.list.is_empty() && app.dialogs.listed.is_none(), "{:?}", app.dialogs.list);
        tables_landed(&mut app);
        assert!(app.dialogs.listing.is_some(), "still waiting for B");
        landed(&second, crate::Landed::Ran(Ok(json!({"layers": ["p20/towns.shp", "p20/roads.shp"]}))));
        tables_landed(&mut app);
        assert_eq!(app.dialogs.list, ["p20/towns.shp", "p20/roads.shp"]);
        assert_eq!(app.dialogs.listed.as_deref(), Some("/data/B.lpkx"));
        assert_eq!(app.dialogs.info.as_deref(), Some("2 tables with geometry"));
        assert!(app.dialogs.listing.is_none() && app.dialogs.error.is_none());
        // Stopped before it ran: why, and no list.
        let third: crate::Slot<crate::Landed> = Default::default();
        app.dialogs.listing = Some(("/data/B.lpkx".into(), third.clone()));
        landed(&third, crate::Landed::NotRun("Cancelled".into()));
        tables_landed(&mut app);
        assert!(app.dialogs.list.is_empty() && app.dialogs.listed.is_none());
        assert_eq!(app.dialogs.error.as_deref(), Some("Cancelled"));
        // Synchronous non-package listing while a package is pending: the older package's late
        // answer does not replace or clear the GeoPackage's tables.
        let fourth: crate::Slot<crate::Landed> = Default::default();
        app.dialogs.a = "/data/A.lpkx".into();
        app.dialogs.listing = Some(("/data/A.lpkx".into(), fourth.clone()));
        app.dialogs.a = "/data/G.gpkg".into();
        tables_listed(&mut app, "/data/G.gpkg", Ok(json!({"layers": ["roads"]})));
        assert!(app.dialogs.listing.is_none());
        landed(&fourth, crate::Landed::NotRun("Cancelled".into()));
        tables_landed(&mut app);
        assert_eq!(app.dialogs.list, ["roads"]);
        assert_eq!(app.dialogs.listed.as_deref(), Some("/data/G.gpkg"));
        assert!(app.dialogs.error.is_none());
        // Editing the path while a package is pending drops the pending reply instead of showing
        // its result or error beside the new path.
        let fifth: crate::Slot<crate::Landed> = Default::default();
        app.dialogs.a = "/data/A.lpkx".into();
        app.dialogs.listing = Some(("/data/A.lpkx".into(), fifth.clone()));
        app.dialogs.a = "/data/C.gpkg".into();
        landed(&fifth, crate::Landed::NotRun("Failed".into()));
        tables_landed(&mut app);
        assert!(app.dialogs.listing.is_none());
        assert!(app.dialogs.error.is_none());
    }

    /// Export Table's picker tells apart standalone tables that share a name, which the project
    /// allows, so the one written is the one meant; a name used once stays as it is.
    #[test]
    fn export_table_labels_tell_tables_with_one_name_apart() {
        use rustgis_engine::data::{Dataset, GeometryType};
        let mut app = RustGisApp::with_sample();
        let first = app.session.project.add_table(Dataset::new("totals", GeometryType::None, vec![]));
        let other = app.session.project.add_table(Dataset::new("ranks", GeometryType::None, vec![]));
        let second = app.session.project.add_table(Dataset::new("totals", GeometryType::None, vec![]));
        let labels = numbered_labels(app.session.project.tables.iter().map(|t| (t.id, t.dataset.name.as_str())));
        let expected = [(first, "totals (1 of 2)"), (other, "ranks"), (second, "totals (2 of 2)")];
        assert_eq!(labels, expected.map(|(id, label)| (id, label.to_string())));
    }

    /// The GeoPackage prompt belongs to the map it opened on, wherever that map goes among the maps;
    /// another map or project refuses it (#2959).
    #[test]
    fn the_gpkg_prompt_follows_its_map_when_the_map_moves() {
        let mut app = RustGisApp::with_sample();
        let first = app.session.map().name.clone();
        let dialogs = Dialogs { source_map: Some(MapOwner::of(&app.session)), ..Dialogs::default() };
        assert!(dialogs.source_owner(&app.session, "gpkg").is_ok());
        app.run("map.new", json!({"name": "Second"})).unwrap();
        assert!(dialogs.source_owner(&app.session, "gpkg").is_err(), "another map is in view");
        app.run("map.activate", json!({"name": first})).unwrap();
        app.run("map.move", json!({"name": first, "to": 1})).unwrap();
        assert_eq!(app.session.project.active_map, 1, "the map in view moved to the end");
        assert!(dialogs.source_owner(&app.session, "gpkg").is_ok(), "the same map, moved");
    }

    #[test]
    fn narrow_desktop_dialog_remembers_its_dragged_position() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;

        let mut app = RustGisApp::with_sample();
        app.dialogs.open("addUrl", &app.session).unwrap();
        let mut h = egui_kittest::Harness::builder()
            .with_size(vec2(480.0, 720.0))
            .allow_missing_glyphs()
            .build_ui_state(|ui, app| show(app, ui.ctx()), app);
        h.run();
        let title = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            let window = h.get_by_role_and_label(Role::Window, "Add Data From URL").rect();
            egui::pos2(window.center().x, window.top() + 12.0)
        };
        let start = title(&h);
        let end = start + vec2(0.0, -100.0);
        h.hover_at(start);
        h.run();
        h.drag_at(start);
        h.run();
        h.hover_at(end);
        h.run();
        h.drop_at(end);
        h.run();
        let moved = title(&h);
        assert!(moved.y < start.y - 80.0, "title moved from {start:?} to {moved:?}");

        h.state_mut().dialogs.open = None;
        h.run();
        let app = h.state_mut();
        app.dialogs.open("addUrl", &app.session).unwrap();
        h.run();
        assert_eq!(title(&h), moved);
    }

    /// A clause's buttons add a field as the expression names it (`"Pop Est"` in quotes, a plain
    /// name as it is), and every operator, `>=` and `NOT` among them; at most `MAX_FIELD_CHIPS`
    /// fields are offered, and none an earlier one shadows (`POP` after `pop`), which takes no
    /// place among them.
    #[test]
    fn the_buttons_add_a_field_as_the_expression_names_it() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::{Field, FieldType};
        let mut fields =
            vec![Field::new("Pop Est", FieldType::Integer), Field::new("pop", FieldType::Integer), Field::new("POP", FieldType::Integer)];
        fields.extend((0..MAX_FIELD_CHIPS).map(|i| Field::new(format!("f{i}"), FieldType::Integer)));
        // Without the interface fonts (`theme::install_fonts`) egui's faces have no "▾".
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .build_ui_state(move |ui, text: &mut String| field_chips(ui, &fields, text), String::new());
        h.run();
        for button in ["Pop Est", ">=", "pop", "AND", "NOT", "IN"] {
            h.get_by_role_and_label(Role::Button, button).click();
            h.run();
        }
        assert_eq!(h.state(), "\"Pop Est\" >= pop AND NOT IN ");
        assert!(h.query_by_role_and_label(Role::Button, "POP").is_none(), "a shadowed field");
        let last = format!("f{}", MAX_FIELD_CHIPS - 3);
        assert!(h.query_by_role_and_label(Role::Button, &last).is_some(), "the first {MAX_FIELD_CHIPS} fields");
        let past = format!("f{}", MAX_FIELD_CHIPS - 2);
        assert!(h.query_by_role_and_label(Role::Button, &past).is_none(), "no more");
    }

    /// The Functions and Variables menus are lists as a box's suggestions are: each entry named
    /// as the list names it, the first highlighted with its help beside (a function's description
    /// and example), the help following the pointer; a click adds the entry (a function open),
    /// ↓ and Enter add the next one, Escape closes the list.
    #[test]
    fn the_menus_are_lists_with_their_help() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::query;
        let fs: Vec<_> = query::functions().take(2).collect();
        let (first, second) = (fs[0], fs[1]);
        let name = |f: query::FuncSpec| format!("{}()", f.name);
        let open = |f: query::FuncSpec| if f.max > 0 { format!("{}(", f.name) } else { format!("{}() ", f.name) };
        let var = *query::VARS[1].names.first().unwrap();
        let mut h = egui_kittest::Harness::builder()
            .with_size(vec2(1000.0, 700.0))
            .allow_missing_glyphs()
            .build_ui_state(move |ui, text: &mut String| field_chips(ui, &[], text), String::new());
        h.run();
        let shows = |h: &egui_kittest::Harness<'_, String>, label: &str| h.query_by_role_and_label(Role::Label, label).is_some();
        h.get_by_role_and_label(Role::Button, "Functions ▾").click();
        h.run();
        assert!(h.query_by_role_and_label(Role::Button, &name(first)).is_some(), "named as the list names it");
        assert!(shows(&h, first.description) && shows(&h, first.example), "the first highlighted, its help shown");
        // Moved onto it: a first position has no motion (egui's pointer delta), so it starts beside.
        let at = h.get_by_role_and_label(Role::Button, &name(second)).rect().center();
        for at in [at - vec2(40.0, 0.0), at] {
            h.event(egui::Event::PointerMoved(at));
            h.run();
        }
        assert!(shows(&h, second.description) && shows(&h, second.example), "the help follows the pointer");
        assert!(!shows(&h, first.description), "one help at a time");
        h.get_by_role_and_label(Role::Button, &name(second)).click();
        h.run();
        assert_eq!(*h.state(), open(second), "added, a function open");
        assert!(h.query_by_role_and_label(Role::Button, &name(second)).is_none(), "the list closed");
        h.get_by_role_and_label(Role::Button, "Variables ▾").click();
        h.run();
        h.key_press(egui::Key::ArrowDown);
        h.run();
        assert!(shows(&h, query::VARS[1].description), "the help follows the highlight");
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(*h.state(), format!("{}{var} ", open(second)), "↓ and Enter add the next");
        h.get_by_role_and_label(Role::Button, "Functions ▾").click();
        h.run();
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(h.query_by_role_and_label(Role::Button, &name(first)).is_none(), "Escape closes it");
        assert_eq!(*h.state(), format!("{}{var} ", open(second)), "adding nothing");
    }

    /// From the keyboard: Tab to Functions ▾ and Enter opens it, ↓ moves the highlight and Enter
    /// adds that function, the focus staying on the button (the arrows don't move it to another
    /// button for Enter to press); Escape closes the list.
    #[test]
    fn the_menus_work_from_the_keyboard() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};
        use rustgis_engine::data::query;
        let fs: Vec<_> = query::functions().take(2).collect();
        let (first, second) = (format!("{}()", fs[0].name), fs[1]);
        let mut h = egui_kittest::Harness::builder()
            .with_size(vec2(1000.0, 700.0))
            .allow_missing_glyphs()
            .build_ui_state(move |ui, text: &mut String| field_chips(ui, &[], text), String::new());
        h.run();
        let on_button = |h: &egui_kittest::Harness<'_, String>| h.get_by_role_and_label(Role::Button, "Functions ▾").is_focused();
        for _ in 0..20 {
            if on_button(&h) {
                break;
            }
            h.key_press(egui::Key::Tab);
            h.run();
        }
        assert!(on_button(&h), "reached with Tab");
        h.key_press(egui::Key::Enter);
        h.run();
        assert!(h.query_by_role_and_label(Role::Button, &first).is_some(), "Enter opens it");
        assert_eq!(*h.state(), "", "and adds nothing yet");
        h.key_press(egui::Key::ArrowDown);
        h.run();
        // The focus stays on the button; a screen reader is pointed at the highlighted row (the
        // button's active descendant), so it reads the entry the arrow moved to.
        let button = h.get_by_role_and_label(Role::Button, "Functions ▾");
        let focused = h.ctx.memory(|m| m.focused()).map(|f| f.accesskit_id());
        assert_eq!(focused, Some(button.accesskit_node().locate().0), "the arrow moves the highlight, not the focus");
        let read = button.accesskit_node().active_descendant().and_then(|row| row.label());
        assert_eq!(read.as_deref(), Some(format!("{}()", second.name).as_str()), "the reader's on the highlighted row");
        h.key_press(egui::Key::Enter);
        h.run();
        let added = if second.max > 0 { format!("{}(", second.name) } else { format!("{}() ", second.name) };
        assert_eq!(*h.state(), added, "Enter adds the highlighted one");
        assert!(h.query_by_role_and_label(Role::Button, &first).is_none(), "and closes the list");
        h.key_press(egui::Key::Enter);
        h.run();
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(h.query_by_role_and_label(Role::Button, &first).is_none(), "Escape closes it");
        assert_eq!(*h.state(), added, "adding nothing");
        // Tab on with the list open: it closes at once, and the very next Enter (the next frame)
        // is the next widget's, Variables ▾, rather than the list's.
        h.key_press(egui::Key::Enter);
        h.run();
        assert!(h.query_by_role_and_label(Role::Button, &first).is_some(), "open again");
        h.key_press(egui::Key::Tab);
        h.step();
        h.key_press(egui::Key::Enter);
        h.step();
        h.run();
        assert!(!on_button(&h), "the focus moved on");
        assert!(h.query_by_role_and_label(Role::Button, &first).is_none(), "Tab closed it");
        let var = rustgis_engine::data::query::VARS[0].names[0];
        assert!(h.query_by_role_and_label(Role::Button, var).is_some(), "Enter opened Variables ▾");
        assert_eq!(*h.state(), added, "and added nothing");
    }

    /// In the app, Enter on Functions ▾ (focused from the keyboard) opens its list and is taken
    /// by it: the dialog doesn't also run with the clause half written.
    #[test]
    fn enter_on_a_clause_menu_does_not_run_the_dialog() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("ui.dialog", json!({"name": "selectByAttributes"})).unwrap();
        app.dialogs.text = "pop_est >".into();
        let mut h = app_harness(app);
        h.run_steps(3);
        h.get_by_role_and_label(Role::Button, "Functions ▾").focus();
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        let first = format!("{}()", rustgis_engine::data::query::functions().next().unwrap().name);
        assert!(h.query_by_role_and_label(Role::Button, &first).is_some(), "the list opened");
        assert_eq!(h.state().dialogs.open, Some("selectByAttributes"), "the dialog is still open");
        assert_eq!(h.state().dialogs.error, None, "and didn't run");
    }

    /// The first layer named `name`, as picked in Select By Attributes' Input Rows.
    fn choose(app: &mut RustGisApp, name: &str) {
        let layer = app.session.map().layer_by_name(name).unwrap();
        app.dialogs.hold_layer(&app.session, layer);
    }

    /// Select By Attributes on Countries with a clause that matches, in the app harness.
    fn sba_ready() -> egui_kittest::Harness<'static, RustGisApp> {
        let mut app = RustGisApp::with_sample();
        app.run("ui.dialog", json!({"name": "selectByAttributes"})).unwrap();
        choose(&mut app, "Countries");
        app.dialogs.text = "pop_est > 100000000".into();
        let mut h = app_harness(app);
        h.run_steps(3);
        h
    }

    fn selected(app: &RustGisApp) -> usize {
        app.session.map().layer_by_name("Countries").map_or(0, |l| l.selection.len())
    }

    /// Frames until the count has landed (it runs on a thread of its own).
    fn counted(h: &mut egui_kittest::Harness<'static, RustGisApp>) {
        for _ in 0..400 {
            h.step();
            if !h.state().dialogs.matching.counting() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the count runs on a thread of its own
        }
        panic!("the count never landed");
    }

    /// The count is made once for a clause and its rows, not once per frame, and reads as it
    /// always did (#2946).
    #[test]
    fn select_by_attributes_counts_once_per_clause_not_per_frame() {
        use egui_kittest::kittest::Queryable;
        let mut h = sba_ready();
        counted(&mut h);
        assert_eq!(h.state().dialogs.matching.starts, 1);
        h.run_steps(10);
        for x in [200.0, 300.0, 250.0] {
            h.hover_at(egui::pos2(x, 300.0));
            h.step();
        }
        assert_eq!(h.state().dialogs.matching.starts, 1, "not counted again by frames");
        assert!(h.query_by_label("Valid expression · 14 matching rows").is_some(), "the number as before");
    }

    /// Adds a layer of three rows, 1 to 3 in `field`, on top of the map in view; returns its id.
    fn add(app: &mut RustGisApp, name: &str, field: &str) -> u32 {
        use rustgis_engine::data::{Dataset, Field, FieldType, GeometryType, Value};
        let mut ds = Dataset::new(name, GeometryType::Point, vec![Field::new(field, FieldType::Integer)]);
        (1..=3).for_each(|v| ds.push(None, vec![Value::Int(v)]));
        app.session.map_mut().add_dataset(ds)
    }

    /// Two layers may have one name: the dialog reads and selects in the one it was opened on, from
    /// its table or as the layer picked in Layers, and in another once its name is chosen.
    #[test]
    fn select_by_attributes_keeps_its_layer_among_two_of_one_name() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        for from_table in [true, false] {
            let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
            let [below, above, lakes] =
                [("Places", "pop"), ("Places", "height"), ("Lakes", "depth")].map(|(name, field)| add(&mut app, name, field));
            let mut open = json!({"name": "selectByAttributes"});
            app.session.active_layer = Some(below);
            if from_table {
                app.session.active_layer = Some(above);
                open["layer"] = json!(below);
            }
            app.run("ui.dialog", open).unwrap();
            // Another layer picked in Layers while the dialog is open doesn't change its layer.
            app.session.active_layer = Some(above);
            app.dialogs.text = "pop > 1".into();
            let mut h = app_harness(app);
            h.run_steps(3);
            let field = |name: &str| h.query_by_role_and_label(Role::Button, name).is_some();
            assert!(field("pop") && !field("height"), "its fields, from its table: {from_table}");
            counted(&mut h);
            assert!(h.query_by_label("Valid expression · 2 matching rows").is_some(), "its rows");
            h.get_by_role_and_label(Role::Button, "Apply").click();
            h.run_steps(2);
            let selected = |h: &egui_kittest::Harness<'static, RustGisApp>| {
                [below, above, lakes].map(|id| h.state().session.map().layer(id).unwrap().selection.clone())
            };
            assert_eq!(h.state().dialogs.error, None);
            assert_eq!(selected(&h), [vec![1, 2], vec![], vec![]], "from its table: {from_table}");

            h.state_mut().run("ui.dialog", json!({"name": "selectByAttributes", "layer": below})).unwrap();
            choose(h.state_mut(), "Lakes");
            h.state_mut().dialogs.text = "depth = 1".into();
            h.run_steps(3);
            h.get_by_role_and_label(Role::Button, "Apply").click();
            h.run_steps(2);
            assert_eq!(selected(&h), [vec![], vec![], vec![0]], "another chosen in the dialog");
        }
    }

    /// Once the layer Select By Attributes was opened on is gone, or another map is in view, Apply is
    /// refused as Add Field's is, though a layer of that name is there.
    #[test]
    fn select_by_attributes_refuses_once_its_layer_is_gone() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        for (command, why) in [("layer.remove", "no longer in the map"), ("map.new", "active project or map changed")] {
            let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
            let below = add(&mut app, "Places", "pop");
            let mut other = add(&mut app, "Places", "height");
            app.run("ui.dialog", json!({"name": "selectByAttributes", "layer": below})).unwrap();
            app.run(command, json!({"layer": below, "name": "Second"})).unwrap();
            if command == "map.new" {
                other = add(&mut app, "Places", "height");
            }
            app.dialogs.text = "height > 1".into();
            let mut h = app_harness(app);
            h.run_steps(3);
            assert!(h.query_by_role_and_label(Role::Button, "height").is_none(), "{command}: another layer's fields");
            h.get_by_role_and_label(Role::Button, "Apply").click();
            h.run_steps(2);
            let error = h.state().dialogs.error.clone().unwrap_or_default();
            assert!(error.contains(why), "{command}: {error:?}");
            assert!(h.state().session.map().layer(other).unwrap().selection.is_empty(), "{command}");
        }
    }

    /// A layer picked in Select By Attributes' list is held in the frame it is picked in: a rename
    /// before the next one can't put another in its place.
    #[test]
    fn select_by_attributes_holds_a_picked_layer_at_once() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        let [lakes, places] = [("Lakes", "depth"), ("Places", "pop")].map(|(name, field)| add(&mut app, name, field));
        app.run("ui.dialog", json!({"name": "selectByAttributes", "layer": places})).unwrap();
        let mut h = app_harness(app);
        h.run_steps(3);
        h.get_by_role_and_label(Role::ComboBox, "Input Rows").click();
        h.run_steps(3);
        h.get_by_role_and_label(Role::Button, "Lakes").click();
        for _ in 0..5 {
            h.step();
            if h.state().dialogs.layer == "Lakes" {
                break;
            }
        }
        assert_eq!(h.state().dialogs.layer, "Lakes");
        assert_eq!(h.state().dialogs.field_layer.map(|(id, _)| id), Some(lakes));
    }

    /// Input Rows tells layers of one name apart by their place in the drawing order, and the one
    /// picked is the one read and selected in; a name used once stays as it is (#5609).
    #[test]
    fn select_by_attributes_picks_between_layers_of_one_name() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        let [below, above, _] =
            [("Places", "pop"), ("Places", "height"), ("Lakes", "depth")].map(|(name, field)| add(&mut app, name, field));
        app.run("edit.enable", json!({"on": true})).unwrap();
        app.run("edit.addField", json!({"layer": above, "name": "pop", "type": "Long"})).unwrap();
        app.run("ui.dialog", json!({"name": "selectByAttributes", "layer": below})).unwrap();
        let mut h = app_harness(app);
        h.run_steps(3);
        // The field clicked is the one Values lists, until another layer is picked.
        h.get_by_role_and_label(Role::Button, "pop").click();
        h.run_steps(2);
        let input = |h: &egui_kittest::Harness<'static, RustGisApp>| h.get_by_role_and_label(Role::ComboBox, "Input Rows").value();
        assert_eq!(input(&h).as_deref(), Some("Places (2 of 2)"));
        h.get_by_role_and_label(Role::ComboBox, "Input Rows").click();
        h.run_steps(3);
        assert!(h.query_by_role_and_label(Role::Button, "Lakes").is_some(), "a name used once");
        h.get_by_role_and_label(Role::Button, "Places (1 of 2)").click();
        h.run_steps(3);
        assert_eq!(input(&h).as_deref(), Some("Places (1 of 2)"));
        assert!(h.query_by_role_and_label(Role::Button, "height").is_some(), "the picked layer's fields");
        h.get_by_role_and_label(Role::Button, "Values ▾").click();
        h.run_steps(2);
        let none = "Click a field, or put the cursor in one, to list its values";
        assert!(h.query_by_label(none).is_some(), "the field was the other layer's, though this one has its name too");
        h.key_press(egui::Key::Escape);
        h.step();
        h.state_mut().dialogs.text = "height > 1".into();
        counted(&mut h);
        assert!(h.query_by_label("Valid expression · 2 matching rows").is_some(), "the picked layer's rows");
        h.get_by_role_and_label(Role::Button, "Apply").click();
        h.run_steps(2);
        assert_eq!(h.state().dialogs.error, None);
        let selected = [above, below].map(|id| h.state().session.map().layer(id).unwrap().selection.clone());
        assert_eq!(selected, [vec![1, 2], vec![]]);
    }

    /// Renamed while Select By Attributes is open on it, a layer is still the one it selects in.
    #[test]
    fn select_by_attributes_follows_its_layers_new_name() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        let [below, above] = ["pop", "height"].map(|field| add(&mut app, "Places", field));
        app.run("ui.dialog", json!({"name": "selectByAttributes", "layer": below})).unwrap();
        app.run("layer.rename", json!({"layer": below, "name": "Towns"})).unwrap();
        app.dialogs.text = "pop > 1".into();
        let mut h = app_harness(app);
        h.run_steps(3);
        assert_eq!(h.state().dialogs.layer, "Towns", "the box has the new name");
        h.get_by_role_and_label(Role::Button, "Apply").click();
        h.run_steps(2);
        let selected = |h: &egui_kittest::Harness<'static, RustGisApp>, id| h.state().session.map().layer(id).unwrap().selection.clone();
        assert_eq!(h.state().dialogs.error, None);
        assert_eq!([below, above].map(|id| selected(&h, id)), [vec![1, 2], vec![]], "renamed");
        // The other layer still has the old name: chosen, it is the one.
        h.state_mut().run("ui.dialog", json!({"name": "selectByAttributes", "layer": below})).unwrap();
        h.state_mut().run("layer.rename", json!({"layer": below, "name": "Villages"})).unwrap();
        h.run_steps(2);
        choose(h.state_mut(), "Places");
        h.state_mut().dialogs.text = "height = 3".into();
        h.run_steps(3);
        h.get_by_role_and_label(Role::Button, "Apply").click();
        h.run_steps(2);
        assert_eq!([below, above].map(|id| selected(&h, id)), [vec![], vec![2]], "the other of the old name chosen");
        // Also when it was renamed while another layer was chosen.
        let lakes = add(h.state_mut(), "Lakes", "depth");
        h.state_mut().run("ui.dialog", json!({"name": "selectByAttributes", "layer": lakes})).unwrap();
        choose(h.state_mut(), "Places");
        h.run_steps(2);
        h.state_mut().run("layer.rename", json!({"layer": lakes, "name": "Ponds"})).unwrap();
        h.state_mut().run("layer.rename", json!({"layer": below, "name": "Lakes"})).unwrap();
        h.run_steps(2);
        choose(h.state_mut(), "Lakes");
        h.state_mut().dialogs.text = "pop = 1".into();
        h.run_steps(3);
        h.get_by_role_and_label(Role::Button, "Apply").click();
        h.run_steps(2);
        assert_eq!([below, above, lakes].map(|id| selected(&h, id)), [vec![0], vec![], vec![]], "renamed with another chosen");
        // Nor does the layer it was opened on take the place of the one chosen by taking its name.
        h.state_mut().run("ui.dialog", json!({"name": "selectByAttributes", "layer": lakes})).unwrap();
        choose(h.state_mut(), "Places");
        h.run_steps(2);
        h.state_mut().run("layer.rename", json!({"layer": lakes, "name": "Places"})).unwrap();
        h.state_mut().dialogs.text = "height = 2".into();
        h.run_steps(3);
        h.get_by_role_and_label(Role::Button, "Apply").click();
        h.run_steps(2);
        assert_eq!([below, above, lakes].map(|id| selected(&h, id)), [vec![], vec![1], vec![]], "renamed to the name chosen");
    }

    /// An edit to the layer, another clause or another layer is counted again; none is answered
    /// with the number for what was before (#2946).
    #[test]
    fn select_by_attributes_count_follows_the_rows_and_the_clause() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::Value;
        let mut h = sba_ready();
        counted(&mut h);
        let (id, fields) = h.state().session.map().layer_by_name("Countries").map(|l| (l.id, l.dataset.fields.len())).unwrap();
        let pop = h.state().session.map().layer_by_name("Countries").and_then(|l| l.dataset.field_index("pop_est")).unwrap();
        let mut attrs = vec![Value::Null; fields];
        attrs[pop] = Value::Int(1_000_000_000);
        h.state_mut().session.map_mut().layer_mut(id).unwrap().dataset.push(None, attrs);
        counted(&mut h);
        assert_eq!(h.state().dialogs.matching.starts, 2, "a row added");
        assert!(h.query_by_label("Valid expression · 15 matching rows").is_some(), "one more than before");
        h.state_mut().dialogs.text = "pop_est > 2000000000".into();
        counted(&mut h);
        assert_eq!(h.state().dialogs.matching.starts, 3, "another clause");
        assert!(h.query_by_label("Valid expression · 0 matching rows").is_some());
        h.state_mut().dialogs.text.clear();
        h.run_steps(3);
        assert_eq!(h.state().dialogs.matching.starts, 3, "an empty clause starts nothing");
        assert!(h.query_by_label_contains("matching rows").is_none(), "and says nothing");
    }

    /// A value edited in place (the rows' number and the fields as before), another layer and a
    /// layer removed are never answered with the number for what was there before (#2946).
    #[test]
    fn select_by_attributes_count_follows_a_value_edit_a_layer_switch_and_a_removal() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::Value;
        let mut h = sba_ready();
        counted(&mut h);
        let (id, pop, row) = {
            let l = h.state().session.map().layer_by_name("Countries").unwrap();
            let rows = rustgis_engine::data::query::select("pop_est > 100000000", &l.dataset).unwrap();
            (l.id, l.dataset.field_index("pop_est").unwrap(), rows[0])
        };
        h.state_mut().session.map_mut().layer_mut(id).unwrap().dataset.features.set_value(row, pop, Value::Int(0));
        counted(&mut h);
        assert!(h.query_by_label("Valid expression · 13 matching rows").is_some(), "one fewer, the same length");
        choose(h.state_mut(), "Cities");
        counted(&mut h);
        assert!(h.query_by_label_contains("Valid expression · 13").is_none(), "not Countries' number for Cities");
        assert!(
            h.query_by_label_contains("matching rows").is_some() || h.query_by_label_contains("Invalid:").is_some(),
            "Cities has its own answer"
        );
        choose(h.state_mut(), "Countries");
        counted(&mut h);
        h.state_mut().session.run("layer.remove", &json!({"layer": "Countries"})).unwrap();
        h.run_steps(3);
        assert!(h.query_by_label_contains("matching rows").is_none(), "a layer that is gone has no count");
    }

    /// A clause that doesn't read is said at once and starts no count (#2946).
    #[test]
    fn select_by_attributes_names_a_bad_clause_without_counting() {
        use egui_kittest::kittest::Queryable;
        let mut h = sba_ready();
        counted(&mut h);
        // Out of the box: put in from outside, the clause would leave its cursor on a word to complete.
        h.ctx.memory_mut(|m| m.surrender_focus(egui::Id::unique("sba_where")));
        h.state_mut().dialogs.text = "(1".into();
        h.step();
        h.get_by_label("Invalid: The expression is missing a closing parenthesis.");
        assert_eq!(h.state().dialogs.matching.starts, 1, "syntax rejection starts no worker");
        h.state_mut().dialogs.text = "nope = 1".into();
        h.step();
        assert!(h.query_by_label("Invalid: no field named 'nope'").is_some(), "said in the frame that sees it");
        assert_eq!(h.state().dialogs.matching.starts, 1, "no second count");
    }

    /// A clause typed is not counted in the frame that draws it (#2946): the count runs on a
    /// thread of its own and is polled by a later frame, however fast it is.
    #[test]
    fn select_by_attributes_does_not_count_in_the_frame_that_draws_it() {
        use egui_kittest::kittest::Queryable;
        let mut h = sba_ready();
        h.state_mut().dialogs.text = "pop_est > 100000000 OR pop_est < 1".into();
        h.step();
        assert!(h.query_by_label_contains("Counting matching rows…").is_some(), "says it is counting");
        assert!(h.query_by_label_contains("Valid expression").is_none(), "no count in the frame that starts it");
    }

    /// Closing the dialog while it counts stops the count (#2946): the worker is not left reading
    /// the layer's rows for a dialog that is gone.
    #[test]
    fn cancelling_select_by_attributes_stops_its_count() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut h = sba_ready();
        let stop = h.state().dialogs.matching.stop_flag();
        assert!(!stop.load(std::sync::atomic::Ordering::Relaxed), "counting for the open dialog");
        h.get_by_role_and_label(Role::Button, "Cancel").click();
        h.step();
        assert_eq!(h.state().dialogs.open, None, "Cancel closed it");
        assert!(stop.load(std::sync::atomic::Ordering::Relaxed), "and the count was told to stop");
    }

    /// Enter on a focused Cancel cancels: the dialog closes and selects nothing (#2599).
    #[test]
    fn enter_on_cancel_cancels() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut h = sba_ready();
        h.get_by_role_and_label(Role::Button, "Cancel").focus();
        h.step();
        h.key_press(egui::Key::Enter);
        h.step();
        assert_eq!(h.state().dialogs.open, None, "Cancel closed it");
        assert_eq!(selected(h.state()), 0, "and nothing was selected");
    }

    /// Enter on a focused field button adds the field, and the clause isn't run with it (#2599).
    #[test]
    fn enter_on_a_field_button_adds_it_only() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut h = sba_ready();
        h.state_mut().dialogs.text = "pop_est > 1 AND".into();
        h.step();
        h.get_by_role_and_label(Role::Button, "continent").focus();
        h.step();
        h.key_press(egui::Key::Enter);
        h.step();
        assert_eq!(h.state().dialogs.text, "pop_est > 1 AND continent ", "the field added");
        assert_eq!(h.state().dialogs.open, Some("selectByAttributes"), "the dialog is still open");
        assert_eq!(h.state().dialogs.error, None, "and didn't run");
        assert_eq!(selected(h.state()), 0);
    }

    /// Enter in the dialog's own box runs it (Shift+Enter breaks the line there, #419), and so
    /// does Enter on its focused Apply, or with nothing focused.
    #[test]
    fn enter_in_the_box_or_on_apply_runs_the_dialog() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut h = sba_ready();
        h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("sba_where")));
        h.step();
        h.key_press(egui::Key::Enter);
        h.step();
        assert_eq!(h.state().dialogs.open, None, "the box's Enter applied");
        let n = selected(h.state());
        assert!(n > 0, "and selected");
        let mut h = sba_ready();
        h.get_by_role_and_label(Role::Button, "Apply").focus();
        h.step();
        h.key_press(egui::Key::Enter);
        h.step();
        assert_eq!(h.state().dialogs.open, None, "Apply's Enter applied");
        assert_eq!(h.state().dialogs.error, None);
        assert_eq!(selected(h.state()), n);
        let mut h = sba_ready();
        h.ctx.memory_mut(|m| m.surrender_focus(egui::Id::unique("sba_where")));
        h.step();
        assert_eq!(h.ctx.memory(|m| m.focused()), None, "nothing focused");
        h.key_press(egui::Key::Enter);
        h.step();
        assert_eq!(h.state().dialogs.open, None, "Enter with nothing focused applied");
        assert_eq!(selected(h.state()), n);
    }

    /// A one-line box gives the focus up in the frame it takes Enter: the dialog's own (Rename)
    /// still runs it; one in another pane drawn before the dialog doesn't (#2599).
    #[test]
    fn enter_in_a_one_line_box_runs_only_its_own_dialog() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        let id = app.session.map().layers.first().map(|l| l.id).unwrap();
        app.run("layer.select", json!({"layer": id})).unwrap();
        app.run("ui.dialog", json!({"name": "renameLayer"})).unwrap();
        app.dialogs.text = "Renamed".into();
        let (mut fonts, mut other) = (false, String::new());
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let ctx = ui.ctx().clone();
                // Another pane's box, drawn before the dialog as the app's panes are.
                egui::Area::new(egui::Id::unique("other_pane")).fixed_pos(egui::pos2(10.0, 850.0)).show(&ctx, |ui| {
                    let label = ui.label("Other");
                    ui.add(egui::TextEdit::singleline(&mut other).id(egui::Id::unique("other_box"))).labelled_by(label.id);
                });
                super::show(app, &ctx);
            },
            app,
        );
        h.run_steps(3);
        h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("other_box")));
        h.run();
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(egui::Id::unique("other_box")), "the other box focused");
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(h.state().dialogs.open, Some("renameLayer"), "the other pane's Enter didn't run it");
        assert_ne!(h.state().session.map().layer(id).unwrap().name, "Renamed");
        h.get_by_role_and_label(Role::TextInput, "Name").focus();
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(h.state().dialogs.open, None, "its own box's Enter ran it");
        assert_eq!(h.state().session.map().layer(id).unwrap().name, "Renamed");
    }

    /// The coordinate systems window takes the map's center only where the map has one.
    #[test]
    fn the_coordinate_systems_window_gets_the_map_center_only_where_it_has_one() {
        let mut app = crate::RustGisApp::with_sample();
        let here = app.session.map().center_lonlat();
        assert_eq!(explorer_center(app.session.map()), Some((here.x, here.y)), "the view's own center");
        // A map of another body: no Earth system's area holds its places.
        app.session.map_mut().body = "mars".to_string();
        assert_eq!(explorer_center(app.session.map()), None);
        // A view the inverse can't place: not the (0, 0) `center_lonlat` falls back on.
        app.session.map_mut().body = "earth".to_string();
        app.session.map_mut().camera.center = rustgis_engine::geom::Coord::new(f64::NAN, f64::NAN);
        assert_eq!(explorer_center(app.session.map()), None);
    }

    /// A dialog opened from the keyboard (Enter on a focused ribbon button) starts with nothing
    /// focused: the next Enter runs it, rather than pressing the button again (#2599).
    #[test]
    fn a_dialog_opened_from_the_keyboard_takes_the_next_enter() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        let id = app.session.map().layers.first().map(|l| l.id).unwrap();
        app.run("layer.select", json!({"layer": id})).unwrap();
        let old = app.session.map().layer(id).unwrap().name.clone();
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let ctx = ui.ctx().clone();
                // The ribbon's button, drawn before the dialog as the ribbon is.
                egui::Area::new(egui::Id::unique("ribbon")).fixed_pos(egui::pos2(10.0, 850.0)).show(&ctx, |ui| {
                    if ui.button("Rename…").clicked() {
                        app.run("ui.dialog", json!({"name": "renameLayer"})).unwrap();
                        app.dialogs.text = "Renamed".into();
                    }
                });
                super::show(app, &ctx);
            },
            app,
        );
        h.run_steps(3);
        h.get_by_role_and_label(Role::Button, "Rename…").focus();
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(h.state().dialogs.open, Some("renameLayer"), "Enter on the button opened it");
        assert_eq!(h.state().session.map().layer(id).unwrap().name, old, "and didn't run it");
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(h.state().dialogs.open, None, "the next Enter ran it");
        assert_eq!(h.state().session.map().layer(id).unwrap().name, "Renamed");
    }

    /// The Rename dialogs aren't modal: Rename Layer renames the layer it was opened on, whatever
    /// Layers picks meanwhile (#5694).
    #[test]
    fn rename_layer_renames_the_layer_it_was_opened_on() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("layer.select", json!({"layer": "Cities"})).unwrap();
        let cities = app.session.active_layer.unwrap();
        app.run("ui.dialog", json!({"name": "renameLayer"})).unwrap();
        app.run("layer.select", json!({"layer": "Lakes"})).unwrap();
        let lakes = app.session.active_layer.unwrap();
        app.dialogs.text = "Towns".into();
        let mut h = app_harness(app);
        h.run_steps(3);
        h.get_by_role_and_label(Role::Button, "Rename").click();
        h.run_steps(2);
        let map = h.state().session.map();
        assert_eq!([cities, lakes].map(|id| map.layer(id).unwrap().name.clone()), ["Towns", "Lakes"]);
        assert_eq!(h.state().dialogs.open, None);
    }

    /// Rename Map and Rename Layout find theirs again while another map is in view, as when opened
    /// from the Browser, or once the layouts are in another order.
    #[test]
    fn rename_map_and_layout_find_theirs_again() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        for which in ["renameMap", "renameLayout"] {
            let mut app = RustGisApp::with_sample();
            let old = open_rename_for_tests(&mut app, which);
            if which == "renameMap" {
                app.run("map.new", json!({})).unwrap();
            } else {
                app.run("layout.new", json!({"name": "Other"})).unwrap();
                app.run("layout.move", json!({"name": "Other", "to": 0})).unwrap();
            }
            app.dialogs.text = "Trail".into();
            let mut h = app_harness(app);
            h.run_steps(3);
            h.get_by_role_and_label(Role::Button, "Rename").click();
            h.run_steps(2);
            assert_eq!(h.state().dialogs.open, None, "{which}");
            let names = every_name(&h.state().session);
            assert!(names.iter().any(|n| n == "Trail") && !names.contains(&old), "{which}: {names:?}");
        }
    }

    /// Renaming the map while a layer's or group's Rename dialog is open leaves it the same map.
    #[test]
    fn rename_layer_and_group_outlast_a_map_rename() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        for which in ["renameLayer", "renameGroup", "renameServiceGroup"] {
            let mut app = RustGisApp::with_sample();
            app.run("layer.select", json!({"layer": "Cities"})).unwrap();
            let old = open_rename_for_tests(&mut app, which);
            app.dialogs.text = "Trail".into();
            let mut h = app_harness(app);
            h.run_steps(3);
            let map = h.state().session.map().name.clone();
            h.state_mut().run("map.rename", json!({"map": map, "name": "Elsewhere"})).unwrap();
            h.run_steps(2);
            h.get_by_role_and_label(Role::Button, "Rename").click();
            h.run_steps(2);
            assert_eq!(h.state().dialogs.open, None, "{which}: {:?}", h.state().dialogs.error);
            let names = every_name(&h.state().session);
            assert!(names.iter().any(|n| n == "Trail") && !names.contains(&old), "{which}: {names:?}");
        }
    }

    /// The name of every layout, map, layer, group and service group in the project.
    fn every_name(s: &Session) -> Vec<String> {
        let mut names: Vec<String> = s.project.layouts.iter().map(|l| l.name.clone()).collect();
        for m in &s.project.maps {
            names.push(m.name.clone());
            names.extend(m.layers.iter().map(|l| l.name.clone()));
            names.extend(m.groups.iter().map(|g| g.name.clone()));
            names.extend(m.service_groups.iter().map(|g| g.name.clone()));
        }
        names
    }

    /// Once what a Rename dialog was opened on is gone, or a layer's or group's map is no longer in
    /// view, Rename says so and changes nothing, though something else has its id or name (#5694).
    #[test]
    fn rename_is_refused_once_its_target_is_gone() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        type Meanwhile = fn(&mut egui_kittest::Harness<'static, RustGisApp>);
        let duplicate_map: Meanwhile = |h| {
            h.state_mut().run("map.duplicate", json!({})).unwrap();
        };
        let cases: [(&str, &str, Meanwhile); 7] = [
            ("renameLayer", "no longer in the map", |h| {
                h.state_mut().run("layer.remove", json!({"layer": "Cities"})).unwrap();
            }),
            ("renameLayer", "active project or map changed", |h| {
                h.state_mut().run("map.new", json!({})).unwrap();
            }),
            // A new project's map and layout have the old one's names.
            ("renameMap", "no longer in the project", |h| {
                h.state_mut().session.run("project.new", &json!({})).unwrap();
            }),
            ("renameLayout", "no longer in the project", |h| {
                h.state_mut().session.run("project.new", &json!({})).unwrap();
                h.state_mut().run("layout.new", json!({"name": "Sheet"})).unwrap();
            }),
            // A map's copy has the same group ids.
            ("renameGroup", "active project or map changed", duplicate_map),
            ("renameServiceGroup", "active project or map changed", duplicate_map),
            // Undo gives the group's id to the next group made.
            ("renameGroup", "removed from the map", |h| {
                let id = h.state().session.map().groups.last().unwrap().id;
                // No draw in between: the dialog never sees the group gone.
                h.state_mut().run("edit.undo", json!({})).unwrap();
                h.state_mut().run("group.add", json!({"name": "Land"})).unwrap();
                assert_eq!(h.state().session.map().groups.last().unwrap().id, id);
            }),
        ];
        // Rename Map and Rename Layout close on the name they opened with, but not once their
        // target is gone.
        let unchanged = cases.iter().filter(|c| matches!(c.0, "renameMap" | "renameLayout")).map(|c| (*c, false));
        for ((which, why, meanwhile), retype) in cases.iter().map(|c| (*c, true)).chain(unchanged) {
            let mut app = RustGisApp::with_sample();
            if which == "renameMap" {
                app.session.run("project.new", &json!({})).unwrap();
            } else {
                app.run("layer.select", json!({"layer": "Cities"})).unwrap();
            }
            open_rename_for_tests(&mut app, which);
            if retype {
                app.dialogs.text = "Trail".into();
            }
            let mut h = app_harness(app);
            h.run_steps(3);
            meanwhile(&mut h);
            h.run_steps(2);
            let before = every_name(&h.state().session);
            h.get_by_role_and_label(Role::Button, "Rename").click();
            h.run_steps(2);
            let error = h.state().dialogs.error.clone().unwrap_or_default();
            assert!(error.contains(why), "{which}: {why}: {error:?}, {:?}", every_name(&h.state().session));
            assert_eq!(h.state().dialogs.open, Some(which), "{which}: {why}");
            assert_eq!(every_name(&h.state().session), before, "{which}: {why}");
        }
    }

    /// If the map or layout was renamed while its Rename dialog was open, submitting the original
    /// name renames it back instead of treating the name as unchanged.
    #[test]
    fn rename_map_and_layout_compare_with_current_name() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        for which in ["renameMap", "renameLayout"] {
            let mut app = RustGisApp::with_sample();
            let old = open_rename_for_tests(&mut app, which);
            let mut h = app_harness(app);
            h.run_steps(3);
            if which == "renameMap" {
                h.state_mut().run("map.rename", json!({"map": old, "name": "Elsewhere"})).unwrap();
            } else {
                h.state_mut().run("layout.rename", json!({"layout": old, "newName": "Elsewhere"})).unwrap();
            }
            h.run_steps(2);
            h.get_by_role_and_label(Role::Button, "Rename").click();
            h.run_steps(2);
            assert_eq!(h.state().dialogs.open, None, "{which}: {:?}", h.state().dialogs.error);
            assert_eq!(renamed_for_tests(h.state(), which), old, "{which}");
        }
    }

    /// Opening `renameGroup` directly via `ui.dialog` without choosing a group refuses instead of
    /// parsing a numeric active layer name as a group id.
    #[test]
    fn rename_group_without_target_does_not_parse_layer_name() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("group.add", json!({"name": "Water", "layers": ["Rivers"]})).unwrap();
        let group_id = app.session.map().groups.last().unwrap().id;
        app.run("layer.select", json!({"layer": "Cities"})).unwrap();
        app.run("layer.rename", json!({"name": group_id.to_string()})).unwrap();
        app.run("ui.dialog", json!({"name": "renameGroup"})).unwrap();
        app.dialogs.text = "Hijacked".into();
        let mut h = app_harness(app);
        h.run_steps(3);
        h.get_by_role_and_label(Role::Button, "Rename").click();
        h.run_steps(2);
        let error = h.state().dialogs.error.clone().unwrap_or_default();
        assert!(error.contains("No group was chosen"), "{error:?}");
        assert_eq!(h.state().dialogs.open, Some("renameGroup"));
        assert_eq!(h.state().session.map().group(group_id).unwrap().name, "Water");
    }

    /// A Rename dialog opens with the name selected, as Save Project As does: typing replaces it,
    /// with no click first, and Enter renames (#5374).
    #[test]
    fn a_rename_box_opens_with_the_name_selected() {
        for which in RENAMES.into_iter().chain(["saveProject"]) {
            let mut app = RustGisApp::with_sample();
            app.run("layer.select", json!({"layer": "Cities"})).unwrap();
            let old = open_rename_for_tests(&mut app, which);
            assert_ne!(old, "Towns", "{which}");
            let mut h = app_harness(app);
            h.run_steps(3);
            h.event(egui::Event::Text("Towns".into()));
            h.run_steps(2);
            assert_eq!(h.state().dialogs.text, "Towns", "{which}: typing replaces the name");
            // Only as it opens: what is typed next adds to it.
            h.event(egui::Event::Text("hip".into()));
            h.run_steps(2);
            assert_eq!(h.state().dialogs.text, "Township", "{which}");
            if which == "saveProject" {
                continue;
            }
            h.key_press(egui::Key::Enter);
            h.run_steps(2);
            assert_eq!(h.state().dialogs.open, None, "{which}: Enter renames");
            assert_eq!(renamed_for_tests(h.state(), which), "Township", "{which}");
        }
    }

    /// Bookmark, coordinates, camera, address, tile and extract dialogs open with the cursor in their
    /// first box, what it holds selected: typing and Delete act on it, and the feature selected on the
    /// map stays (#5838).
    #[test]
    fn the_dialogs_with_a_text_box_take_what_is_typed_and_delete_from_the_map() {
        for which in ["bookmark", "goToXY", "camera", "addUrl", "addTiles", "extractTiles"] {
            let mut app = RustGisApp::with_sample();
            if which == "extractTiles" {
                app.run("map.addTiles", json!({"id":"atlas","url":"https://tiles.invalid/world.pmtiles","visible":false})).unwrap();
            }
            let cities = app.session.layer_id(&json!({"layer": "Cities"})).unwrap();
            app.run("select.rows", json!({"layer": cities, "rows": [0]})).unwrap();
            // The whole window, whose map takes the Delete no box has.
            let mut h = egui_kittest::Harness::builder()
                .with_size(vec2(1400.0, 1000.0))
                .with_max_steps(8)
                .with_context_setup(|ctx| crate::theme::install_fonts(ctx, &[], None))
                .build_ui_state(
                    |ui, app: &mut RustGisApp| {
                        let ctx = ui.ctx().clone();
                        app.logic(&ctx);
                        app.ui(ui);
                    },
                    app,
                );
            let left = |h: &egui_kittest::Harness<RustGisApp>| h.state().session.map().layer(cities).unwrap().dataset.features.len();
            let typed = |h: &egui_kittest::Harness<RustGisApp>| {
                let d = &h.state().dialogs;
                match which {
                    "goToXY" | "camera" => d.a.clone(),
                    "extractTiles" => d.extract.as_ref().unwrap().bounds.clone(),
                    _ => d.text.clone(),
                }
            };
            h.run_steps(2);
            let all = left(&h);
            let mut params = json!({"name":which});
            if which == "extractTiles" {
                params["index"] = json!(0);
            }
            h.state_mut().run("ui.dialog", params).unwrap();
            h.run_steps(3);
            h.key_press(egui::Key::Delete);
            h.run_steps(2);
            assert_eq!((typed(&h).as_str(), left(&h)), ("", all), "{which}: Delete takes the text the box opened with");
            h.event(egui::Event::Text("12".into()));
            h.run_steps(2);
            h.event(egui::Event::Text("3".into()));
            h.run_steps(2);
            assert_eq!(typed(&h), "123", "{which}: what is typed");
        }
    }

    /// By Coordinates refuses a position it can't read and gives that box the focus back, as the
    /// boxes above it are grayed out (#5838).
    #[test]
    fn a_refused_position_gives_its_box_the_focus_back() {
        let mut app = RustGisApp::with_sample();
        app.run("ui.dialog", json!({"name": "goToXY"})).unwrap();
        app.dialogs.text = "nowher".into();
        let mut h = app_harness(app);
        h.run_steps(3);
        h.event(egui::Event::Text("e".into()));
        h.run_steps(2);
        assert_eq!(h.state().dialogs.text, "nowhere", "typing goes on in the position");
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert!(h.state().dialogs.error.is_some(), "refused");
        h.key_press(egui::Key::Backspace);
        h.run_steps(2);
        assert_eq!(h.state().dialogs.text, "nowher", "Backspace acts on the position");
    }

    /// A name refused, by Enter or by the button, gives the name box the focus back with the text and
    /// the cursor as they were: what is typed next goes on from there, and Enter renames (#5374).
    #[test]
    fn a_refused_name_gives_the_box_the_focus_back() {
        use egui_kittest::kittest::Queryable;
        for which in RENAMES.into_iter().chain(["saveProject"]) {
            // Save Project As takes a long name, but no folder.
            let bad = if which == "saveProject" { "a/b".to_string() } else { "é".repeat(201) };
            for (typed, button) in [("", false), ("", true), (bad.as_str(), false), (bad.as_str(), true)] {
                // A map or a layout closes on an empty name.
                if typed.is_empty() && matches!(which, "renameMap" | "renameLayout") {
                    continue;
                }
                let case = format!("{which}, {} characters, button {button}", typed.chars().count());
                let mut app = RustGisApp::with_sample();
                app.run("layer.select", json!({"layer": "Cities"})).unwrap();
                let old = open_rename_for_tests(&mut app, which);
                let mut h = app_harness(app);
                h.run_steps(3);
                h.key_press(egui::Key::Backspace);
                h.run_steps(2);
                h.event(egui::Event::Text(typed.into()));
                h.run_steps(2);
                // Before the last letter, where typing goes on.
                h.key_press(egui::Key::ArrowLeft);
                h.run_steps(2);
                let (before, after) = typed.split_at(typed.char_indices().next_back().map_or(0, |(i, _)| i));
                if button {
                    h.get_by_role_and_label(egui::accesskit::Role::Button, if which == "saveProject" { "Save" } else { "Rename" }).click();
                } else {
                    h.key_press(egui::Key::Enter);
                }
                h.run_steps(3);
                assert!(h.state().dialogs.error.is_some(), "{case}: refused");
                assert_eq!((h.state().dialogs.open, h.state().dialogs.text.as_str()), (Some(which), typed), "{case}");
                h.event(egui::Event::Text("ab".into()));
                h.run_steps(2);
                assert_eq!(h.state().dialogs.text, format!("{before}ab{after}"), "{case}: typing goes on in the box");
                if which == "saveProject" {
                    continue;
                }
                assert_eq!(renamed_for_tests(h.state(), which), old, "{case}");
                // Cut back to 200 characters, or the one letter left.
                for _ in 0..if typed.is_empty() { 1 } else { 3 } {
                    h.key_press(egui::Key::Backspace);
                    h.run_steps(2);
                }
                h.key_press(egui::Key::Enter);
                h.run_steps(2);
                assert_eq!(h.state().dialogs.open, None, "{case}: Enter renames");
                let new = if typed.is_empty() { "a".to_string() } else { "é".repeat(200) };
                assert_eq!(renamed_for_tests(h.state(), which), new, "{case}");
            }
        }
    }

    /// A Rename box opened while the window is behind another asks for the focus once, not in every
    /// frame until the window comes forward (#5374).
    #[test]
    fn a_rename_box_behind_another_window_takes_the_focus_once() {
        let mut app = RustGisApp::with_sample();
        app.run("layer.select", json!({"layer": "Cities"})).unwrap();
        let mut h = app_harness(app);
        h.input_mut().focused = false;
        h.run_steps(2);
        open_rename_for_tests(h.state_mut(), "renameLayer");
        h.run_steps(4);
        assert!(!h.ctx.input(|i| i.focused), "the window is behind");
        let focused = h.ctx.memory(|m| m.focused()).expect("the box has the focus");
        h.ctx.memory_mut(|m| m.surrender_focus(focused));
        h.run_steps(3);
        assert_eq!(h.ctx.memory(|m| m.focused()), None, "the box took the focus again");
    }

    /// Enter that another pane's one-line box takes in the very first frame drawing a dialog,
    /// before the focus recorder has run once, doesn't run the dialog (#2599).
    #[test]
    fn enter_before_the_focus_is_recorded_does_not_run_the_dialog() {
        let mut app = RustGisApp::with_sample();
        let id = app.session.map().layers.first().map(|l| l.id).unwrap();
        app.run("layer.select", json!({"layer": id})).unwrap();
        let old = app.session.map().layer(id).unwrap().name.clone();
        app.run("ui.dialog", json!({"name": "renameLayer"})).unwrap();
        app.dialogs.text = "Renamed".into();
        let ctx = egui::Context::default();
        let (mut other, other_id) = (String::new(), egui::Id::unique("cold_other_box"));
        let mut took_enter = false;
        ctx.memory_mut(|m| m.request_focus(other_id));
        let enter =
            egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 900.0)));
        let input = egui::RawInput { screen_rect, events: vec![enter], ..Default::default() };
        ctx.run_ui(input, |ui| {
            egui::Area::new(egui::Id::unique("cold_other_pane")).show(ui.ctx(), |ui| {
                took_enter |= ui.add(egui::TextEdit::singleline(&mut other).id(other_id)).lost_focus();
            });
            super::show(&mut app, ui.ctx());
        })
        // Nothing renders this pass: its textures are dropped.
        .textures_delta
        .clear();
        assert!(took_enter, "the box took the Enter");
        assert_eq!(app.dialogs.open, Some("renameLayer"), "the dialog didn't run");
        assert_eq!(app.session.map().layer(id).unwrap().name, old);
    }

    /// Enter on a focused drop-down opens it, and the dialog doesn't run (#2599).
    #[test]
    fn enter_on_a_drop_down_opens_it_only() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut h = sba_ready();
        h.get_by_role_and_label(Role::ComboBox, "Selection Type").focus();
        h.step();
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert!(h.query_by_label("Add To Current Selection").is_some(), "the drop-down opened");
        assert_eq!(h.state().dialogs.open, Some("selectByAttributes"), "the dialog is still open");
        assert_eq!(selected(h.state()), 0, "and didn't run");
    }

    /// Shift+Tab from Rename's button into its box moves the focus as the next frame begins; Enter
    /// in that very frame, the box taking it, runs the dialog.
    #[test]
    fn enter_right_after_shift_tab_into_the_box_runs_the_dialog() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        let id = app.session.map().layers.first().map(|l| l.id).unwrap();
        app.run("layer.select", json!({"layer": id})).unwrap();
        app.run("ui.dialog", json!({"name": "renameLayer"})).unwrap();
        app.dialogs.text = "Renamed".into();
        let mut h = app_harness(app);
        h.run_steps(3);
        h.get_by_role_and_label(Role::Button, "Rename").focus();
        h.run();
        // Two passes in a row, by hand: the harness runs one more between its steps, by which the
        // focus has moved already.
        let ctx = h.ctx.clone();
        let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 900.0)));
        let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
        for event in [key(egui::Key::Tab, egui::Modifiers::SHIFT), key(egui::Key::Enter, egui::Modifiers::NONE)] {
            let input = egui::RawInput { screen_rect, events: vec![event], ..Default::default() };
            // Nothing renders these passes: their textures are dropped.
            ctx.run_ui(input, |ui| super::show(h.state_mut(), ui.ctx())).textures_delta.clear();
        }
        assert_eq!(h.state().dialogs.open, None, "the box's Enter ran it");
        assert_eq!(h.state().session.map().layer(id).unwrap().name, "Renamed");
    }

    /// In the app (its whole frame, shortcuts included), Escape closes a clause's Functions list:
    /// the Escape shortcut (the Explore tool) doesn't take it first, so the tool is left as it was.
    #[test]
    fn escape_closes_a_clause_list_in_the_app() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("tool.set", json!({"tool": "zoomIn"})).unwrap();
        app.run("ui.dialog", json!({"name": "selectByAttributes"})).unwrap();
        app.dialogs.text = "pop_est > 1".into();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        // Typing in the clause first: a click on the button doesn't leave the box's focus behind
        // to close the list it opens.
        h.query_all_by_role(Role::MultilineTextInput).find(|n| n.value().as_deref() == Some("pop_est > 1")).unwrap().click();
        h.run_steps(2);
        assert!(
            h.query_all_by_role(Role::MultilineTextInput).any(|n| n.value().as_deref() == Some("pop_est > 1") && n.is_focused()),
            "the clause has the focus"
        );
        h.get_by_role_and_label(Role::Button, "Functions ▾").click();
        h.run_steps(2);
        let first = format!("{}()", rustgis_engine::data::query::functions().next().unwrap().name);
        assert!(h.query_by_role_and_label(Role::Button, &first).is_some(), "open, and still open a frame later");
        // A shortcut with Ctrl (⌘) isn't the list's: it still runs (Mod+Minus zooms out).
        let res = h.state().session.map().camera.res;
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Minus);
        h.run_steps(2);
        assert!(h.state().session.map().camera.res > res, "zoomed out");
        assert!(h.query_by_role_and_label(Role::Button, &first).is_some(), "with the list still open");
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        assert!(h.query_by_role_and_label(Role::Button, &first).is_none(), "Escape closed it");
        assert_eq!(h.state().dialogs.open, Some("selectByAttributes"), "not the dialog");
        assert_eq!(h.state().session.tool, rustgis_engine::Tool::ZoomIn, "nor switched the tool");
    }

    /// Project Properties sets the project's coordinate system and its first-layer option through
    /// `project.coordinateSystem`, and opens on what the project has; the map's Coordinate System
    /// window then offers the project's system.
    #[test]
    fn project_properties_set_the_system_the_map_dialog_offers() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("ui.dialog", json!({"name": "projectProperties"})).unwrap();
        assert_eq!((app.dialogs.text.as_str(), app.dialogs.flag), ("", false));
        app.dialogs.text = "EPSG:2056".into();
        app.dialogs.flag = true;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        h.get_by_role_and_label(Role::Button, "Apply").click();
        h.run_steps(4);
        let p = &h.state().session.project;
        assert_eq!((p.coordinate_system, p.crs_from_first_layer), (Some(rustgis_engine::data::raster::Crs::Epsg(2056)), true));
        assert_eq!(h.state().dialogs.open, None, "applied and closed");
        h.state_mut().run("ui.dialog", json!({"name": "projectProperties"})).unwrap();
        assert_eq!((h.state().dialogs.text.as_str(), h.state().dialogs.flag), ("EPSG:2056", true), "opens on what it has");
        h.state_mut().dialogs.open = None;
        h.state_mut().run("ui.dialog", json!({"name": "coordinateSystem"})).unwrap();
        h.run_steps(4);
        h.get_by_role_and_label(Role::Button, "Use the project's").click();
        h.run_steps(2);
        h.get_by_role_and_label(Role::Button, "Apply").click();
        h.run_steps(4);
        assert_eq!(h.state().session.map().projection.code(), "EPSG:2056");
    }

    /// Go To XY with the map's own system picked: when the map's projection changes while the
    /// dialog is open, X and Y take the center in the new system, never the old numbers read in
    /// it; numbers typed stay as they are frame after frame.
    #[test]
    fn go_to_xy_follows_the_maps_system_changing_under_it() {
        let mut app = RustGisApp::with_sample();
        app.run("map.projection", json!({"type": "EPSG:2056"})).unwrap();
        app.run("map.goToXY", json!({"lon": 7.44, "lat": 46.95})).unwrap();
        app.dialogs.open("goToXY", &app.session).unwrap();
        app.dialogs.xy_system = "map".into();
        let frame = |app: RustGisApp| {
            let mut h = egui_kittest::Harness::builder()
                .with_size(vec2(1400.0, 1000.0))
                .with_max_steps(8)
                .with_context_setup(|ctx| crate::theme::install_fonts(ctx, &[], None))
                .build_ui_state(
                    |ui, app: &mut RustGisApp| {
                        let ctx = ui.ctx().clone();
                        app.logic(&ctx);
                        app.ui(ui);
                    },
                    app,
                );
            h.run_steps(2);
            h.into_state()
        };
        let mut app = frame(app);
        let lv95 = center_in(app.session.map(), "map").unwrap();
        assert_eq!([app.dialogs.a.clone(), app.dialogs.b.clone()], lv95, "the center in LV95");
        assert!(app.dialogs.a.parse::<f64>().unwrap() > 2_000_000.0, "{}", app.dialogs.a);
        app.run("map.projection", json!({"type": "mercator"})).unwrap();
        let mut app = frame(app);
        let mercator = center_in(app.session.map(), "map").unwrap();
        assert_eq!([app.dialogs.a.clone(), app.dialogs.b.clone()], mercator, "the center in Web Mercator, not LV95's numbers");
        assert_eq!(app.dialogs.xy_system, "map");
        // Numbers typed stay.
        app.dialogs.a = "830000".into();
        let app = frame(app);
        assert_eq!(app.dialogs.a, "830000");
    }

    /// A system starred in the coordinate systems window is listed under Favourites by every
    /// coordinate system box, drawn by the app as it is.
    #[test]
    fn a_coordinate_system_box_lists_the_favorites_before_the_recent() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.ui.favorite_crs = vec!["EPSG:3857".into()];
        app.ui.recent_crs = vec!["EPSG:2056".into()];
        app.run("ui.dialog", json!({"name": "projectProperties"})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        h.get_by_role_and_label(Role::TextInput, "Coordinate system").click();
        h.run_steps(3);
        assert!(h.query_by_label("Favourites").is_some(), "the favorites' heading");
        assert!(h.query_all_by_label_contains("Pseudo-Mercator").count() >= 1, "the favorite is listed");
        assert!(h.query_all_by_label_contains("CH1903+ / LV95").count() >= 1, "and the recent one");
    }

    /// In the app, Escape in a coordinate system box closes its list, not the dialog (Project
    /// Properties here), and the Escape shortcut (the Explore tool) doesn't take it; Enter in the
    /// blank box takes no recent system, while ↓ then Enter does.
    #[test]
    fn a_coordinate_system_box_keeps_its_keys_in_the_app() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.ui.recent_crs = vec!["EPSG:2056".into()];
        app.run("tool.set", json!({"tool": "zoomIn"})).unwrap();
        app.run("ui.dialog", json!({"name": "projectProperties"})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        h.get_by_role_and_label(Role::TextInput, "Coordinate system").click();
        h.run_steps(2);
        // Under the box.
        let shown = |h: &egui_kittest::Harness<'_, RustGisApp>| h.query_all_by_label_contains("CH1903+ / LV95").count();
        assert_eq!(shown(&h), 1, "the recent list opened");
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        assert_eq!(shown(&h), 0, "Escape closed it");
        assert_eq!(h.state().dialogs.open, Some("projectProperties"), "not the dialog");
        assert_eq!(h.state().session.tool, rustgis_engine::Tool::ZoomIn, "nor switched the tool");
        // ↓ chooses the recent one, Enter takes it.
        h.get_by_role_and_label(Role::TextInput, "Coordinate system").click();
        h.run_steps(2);
        h.key_press(egui::Key::ArrowDown);
        h.run_steps(1);
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(h.state().dialogs.text, "EPSG:2056");
        // Emptied again, Enter in the blank box takes no recent system: that ↓ chose nothing for the
        // next time.
        h.state_mut().dialogs.text.clear();
        h.get_by_role_and_label(Role::TextInput, "Coordinate system").click();
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(h.state().dialogs.text, "", "no stale choice");
    }

    /// Every opening of a dialog has its own number, the same dialog again included: the coordinate
    /// systems window tells the drawings of a drop apart by it.
    #[test]
    fn each_opening_of_a_dialog_is_counted() {
        let app = RustGisApp::with_sample();
        let mut dialogs = Dialogs::default();
        dialogs.open("addDxf", &app.session).unwrap();
        let first = dialogs.opened;
        dialogs.open("addDxf", &app.session).unwrap();
        let second = dialogs.opened;
        dialogs.open("projectProperties", &app.session).unwrap();
        assert!(first < second && second < dialogs.opened, "{first} {second} {}", dialogs.opened);
        assert!(dialogs.open("noSuchDialog", &app.session).is_err());
        assert_eq!(dialogs.opened, second + 1, "a refused opening is not counted");
        assert!(dialogs.open_on_table("addField", &app.session, 9999).is_err());
        assert_eq!(dialogs.opened, second + 1, "nor one on a table that is not there");
    }

    /// Add Field and Calculate Field opened from a layer's table act on that layer, not the one
    /// picked in Layers, keep it while the dialog is open, and refuse once its map or layer is
    /// gone.
    #[test]
    fn field_dialogs_keep_the_layer_their_table_shows() {
        use rustgis_engine::data::{Dataset, Field, FieldType, GeometryType, Value as V};
        let make = |name: &str| {
            let mut ds =
                Dataset::new(name, GeometryType::Point, vec![Field::new("Name", FieldType::Text), Field::new("Pop", FieldType::Integer)]);
            ds.push(None, vec![V::Text("a".into()), V::Int(1)]);
            ds
        };
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let cities = app.session.map_mut().add_dataset(make("Cities"));
        let lakes = app.session.map_mut().add_dataset(make("Lakes"));
        app.run("edit.enable", json!({"on": true})).unwrap();
        app.session.active_layer = Some(lakes);

        app.run("ui.dialog", json!({"name": "addField", "layer": cities})).unwrap();
        assert_eq!(app.dialogs.layer, "Cities");
        assert_eq!(app.dialogs.field_layer.map(|(id, _)| id), Some(cities));
        let p = app.dialogs.on_field(&app.session, json!({"name": "Score", "type": "Long"})).unwrap();
        assert_eq!(p, json!({"name": "Score", "type": "Long", "layer": cities}), "the table's layer, not Layers' pick");
        app.run("edit.addField", p).unwrap();
        assert!(app.session.map().layer(cities).unwrap().dataset.field_index("Score").is_some());
        assert!(app.session.map().layer(lakes).unwrap().dataset.field_index("Score").is_none(), "Lakes is untouched");

        app.run("ui.dialog", json!({"name": "calculateField", "layer": cities})).unwrap();
        assert_eq!(app.dialogs.layer, "Cities");
        assert_eq!(app.dialogs.a, "Score", "the table's last field");
        app.session.active_layer = Some(lakes);
        assert_eq!(app.dialogs.field_target(&app.session).map(|l| l.name.as_str()), Some("Cities"));
        let p = app.dialogs.on_field(&app.session, json!({"field": "Pop", "expression": "Pop * 3"})).unwrap();
        assert_eq!(p["layer"], json!(cities));
        app.run("edit.calculateField", p).unwrap();
        let pop = |app: &RustGisApp, id: u32| {
            let d = &app.session.map().layer(id).unwrap().dataset;
            d.value(0, d.field_index("Pop").unwrap()).to_string()
        };
        assert_eq!((pop(&app, cities), pop(&app, lakes)), ("3".to_string(), "1".to_string()));

        app.run("ui.dialog", json!({"name": "addField", "layer": cities})).unwrap();
        app.run("layer.remove", json!({"layer": cities})).unwrap();
        let e = app.dialogs.on_field(&app.session, json!({"name": "Score", "type": "Long"})).unwrap_err();
        assert!(e.contains("no longer in the map"), "{e}");

        app.run("ui.dialog", json!({"name": "calculateField", "layer": lakes})).unwrap();
        app.run("map.new", json!({"name": "Second"})).unwrap();
        assert!(app.dialogs.field_target(&app.session).is_none());
        let e = app.dialogs.on_field(&app.session, json!({"field": "Pop", "expression": "1"})).unwrap_err();
        assert!(e.contains("active project or map changed"), "{e}");
    }

    /// Add Field and Calculate Field name the layer or table they will change, also once Layers
    /// has picked another one.
    #[test]
    fn field_dialogs_name_what_they_change() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("layer.addDataText", json!({"fileName": "notes.csv", "text": "Name\nfirst\n"})).unwrap();
        app.run("edit.enable", json!({"on": true})).unwrap();
        let table = app.session.project.tables[0].id;
        let id = |app: &RustGisApp, name: &str| app.session.map().layers.iter().find(|l| l.name == name).unwrap().id;
        let (cities, countries) = (id(&app, "Cities"), id(&app, "Countries"));
        app.session.active_layer = Some(cities);
        let mut h = app_harness(app);
        h.run_steps(3);
        // The names Layers itself shows, before a dialog adds one.
        let shown = |h: &egui_kittest::Harness<'_, RustGisApp>| ["Cities", "Countries", "notes"].map(|n| h.query_all_by_label(n).count());
        let [c, o, t] = shown(&h);
        for which in ["addField", "calculateField"] {
            // Opened from a layer's table: that layer, whatever Layers picks next.
            h.state_mut().run("ui.dialog", json!({"name": which, "layer": cities})).unwrap();
            h.state_mut().session.active_layer = Some(countries);
            h.run_steps(3);
            assert_eq!(shown(&h), [c + 1, o, t], "{which} on a layer's table");
            // Opened from the ribbon: the layer picked in Layers, as it changes.
            h.state_mut().run("ui.dialog", json!({"name": which})).unwrap();
            h.run_steps(3);
            assert_eq!(shown(&h), [c, o + 1, t], "{which} on the picked layer");
            h.state_mut().session.active_layer = Some(cities);
            h.run_steps(3);
            assert_eq!(shown(&h), [c + 1, o, t], "{which} once Layers picks another");
            h.state_mut().run("ui.dialog", json!({"name": which, "table": table})).unwrap();
            h.run_steps(3);
            assert_eq!(shown(&h), [c, o, t + 1], "{which} on a standalone table");
        }
    }

    /// Add Field opened from the ribbon or command search follows whatever Layers picks, as before.
    #[test]
    fn ribbon_field_dialog_still_follows_layers() {
        let mut app = RustGisApp::with_sample();
        app.run("ui.dialog", json!({"name": "addField"})).unwrap();
        assert!(app.dialogs.field_layer.is_none());
        assert!(app.dialogs.field_map.is_none());
    }

    /// **Use** in the coordinate systems window only fills the box of the dialog that asked (Project
    /// Properties): Enter on the focused button is its click, not the dialog's Apply.
    #[test]
    fn use_by_the_keyboard_in_the_window_does_not_apply_the_dialog() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("ui.dialog", json!({"name": "projectProperties"})).unwrap();
        let before = app.session.project.coordinate_system;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        h.get_by_label("Browse coordinate systems").click();
        h.run_steps(4);
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search").type_text("3035");
        h.run_steps(3);
        h.get_by_label_contains("LAEA Europe").click();
        h.run_steps(3);
        h.get_by_label("Use EPSG:3035").focus();
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(4);
        assert_eq!(h.state().session.project.coordinate_system, before, "the project is not changed by Use");
        assert_eq!(h.state().dialogs.open, Some("projectProperties"), "the dialog stays open");
        assert!(h.state().dialogs.text.contains("3035"), "the box holds what was used: {}", h.state().dialogs.text);
    }

    /// A bare number in a box is read as `Crs::parse` reads it: EPSG's, or ESRI's for one EPSG lacks.
    #[test]
    fn a_bare_number_is_typed_as_the_parser_reads_it() {
        use rustgis_engine::data::raster::Crs;
        for (typed, code) in [("2056", "EPSG:2056"), ("102100", "EPSG:102100"), ("102033", "ESRI:102033")] {
            assert_eq!(typed_crs(typed), code);
            assert_eq!(Crs::parse(typed).map(|c| c.label()), Crs::parse(code).map(|c| c.label()), "{typed}");
        }
    }

    /// A scale's commas go only where they group thousands: a decimal comma is left for the
    /// command to refuse, not read as a bigger number.
    #[test]
    fn a_scale_box_takes_commas_only_between_thousands() {
        for (typed, sent) in [
            ("50,000", "50000"),
            (" 1,000,000 ", "1000000"),
            ("1,000,000.5", "1000000.5"),
            ("50000", "50000"),
            ("1,5", "1,5"),
            ("50,00", "50,00"),
            ("1234,567", "1234,567"),
            (",500", ",500"),
            ("1,000.5,5", "1,000.5,5"),
            ("", ""),
        ] {
            assert_eq!(scale_text(typed), sent, "{typed}");
        }
        let mut s = rustgis_engine::Session::new(rustgis_engine::Project::default());
        let refused = s.run("map.goToXY", &json!({"lon": 0, "lat": 0, "scale": scale_text("1,5")})).unwrap_err();
        assert!(refused.contains("scale must be a positive number"), "{refused}");
    }

    /// A field dialog opened on a standalone table acts on that table, and on no other once
    /// another project is open: table ids start again in each project.
    #[test]
    fn a_table_dialog_refuses_another_project() {
        let mut app = RustGisApp::with_sample();
        let csv = json!({"fileName": "sites.csv", "text": "id,street\n1,Rue Cler\n"});
        app.run("layer.addDataText", csv.clone()).unwrap();
        let id = app.session.project.tables[0].id;
        app.run("ui.dialog", json!({"name": "addField", "table": id})).unwrap();
        let p = app.dialogs.on_table(&app.session, json!({"name": "note"})).unwrap();
        assert_eq!(p["table"], json!(id));
        app.run("project.new", json!({})).unwrap();
        app.run("layer.addDataText", csv).unwrap();
        assert_eq!(app.session.project.tables[0].id, id, "the new project's table has the same id");
        assert!(app.dialogs.on_table(&app.session, json!({"name": "note"})).is_err());
    }

    /// A case-shadowed field cannot be selected or submitted as another column by the dialog.
    #[test]
    fn table_calculation_dialog_refuses_a_shadowed_field() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        app.run("layer.addDataText", json!({"fileName": "names.csv", "text": "Name,name\nfirst,second\n"})).unwrap();
        app.run("edit.enable", json!({"on": true})).unwrap();
        let id = app.session.project.tables[0].id;
        app.run("ui.dialog", json!({"name": "calculateField", "table": id})).unwrap();
        let mut h = app_harness(app);
        h.run_steps(3);
        // A stale choice (for example after a schema change) must not reach the first column.
        h.state_mut().dialogs.a = "name".into();
        h.state_mut().dialogs.text = "'changed'".into();
        h.run_steps(1);
        h.get_by_label("Calculate").click();
        h.run_steps(2);
        assert_eq!(h.state().dialogs.open, Some("calculateField"));
        assert!(h.state().dialogs.error.is_some());
        let ds = &h.state().session.project.tables[0].dataset;
        assert_eq!(ds.value(0, 0), &rustgis_engine::data::Value::Text("first".into()));
        assert_eq!(ds.value(0, 1), &rustgis_engine::data::Value::Text("second".into()));
        // The reachable first name is still offered and works.
        h.get_by_role(egui::accesskit::Role::ComboBox).click();
        h.run_steps(2);
        assert!(h.query_by_label("name").is_none(), "the shadowed option is not offered");
        h.get_by_label("Name").click();
        h.run_steps(2);
        h.get_by_label("Calculate").click();
        h.run_steps(2);
        assert_eq!(h.state().dialogs.open, None);
        let ds = &h.state().session.project.tables[0].dataset;
        assert_eq!(ds.value(0, 0), &rustgis_engine::data::Value::Text("changed".into()));
        assert_eq!(ds.value(0, 1), &rustgis_engine::data::Value::Text("second".into()));
    }

    /// Calculate Field suggests as the expression is typed (#1240): Enter takes the highlighted
    /// field, quoted as the expression needs, and doesn't calculate; Escape closes the list, or
    /// a call's signature, and leaves the dialog and the text as they are.
    #[test]
    fn calculate_field_suggests_the_fields_as_its_expression_is_typed() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        app.run("layer.addDataText", json!({"fileName": "pops.csv", "text": "Pop Est,name\n1,a\n"})).unwrap();
        app.run("edit.enable", json!({"on": true})).unwrap();
        let id = app.session.project.tables[0].id;
        app.run("ui.dialog", json!({"name": "calculateField", "table": id})).unwrap();
        let mut h = app_harness(app);
        h.run_steps(3);
        h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("cf_expression")));
        h.run();
        h.event(egui::Event::Text("po".into()));
        h.run();
        assert!(h.query_by_role_and_label(Role::Button, "\"Pop Est\"").is_some(), "the field offered, as written");
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(h.state().dialogs.text, "\"Pop Est\"");
        assert_eq!(h.state().dialogs.open, Some("calculateField"), "Enter took the field, not Calculate");
        h.event(egui::Event::Text(" * ro".into()));
        h.run();
        assert!(h.query_by_role_and_label(Role::Button, "round()").is_some(), "the function offered");
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(h.query_by_role_and_label(Role::Button, "round()").is_none(), "the list closed");
        assert_eq!(h.state().dialogs.text, "\"Pop Est\" * ro");
        assert_eq!(h.state().dialogs.open, Some("calculateField"));
        // In a call its signature shows; Escape closes it, not the dialog.
        h.event(egui::Event::Text(" + round(".into()));
        h.run();
        assert!(h.query_by_role_and_label(Role::Label, "round(x[, places])").is_some(), "the signature shown");
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(h.query_by_role_and_label(Role::Label, "round(x[, places])").is_none(), "the signature closed");
        assert_eq!(h.state().dialogs.open, Some("calculateField"), "Escape took the signature, not the dialog");
    }

    /// A word still being chosen from the suggestions isn't called invalid: `pop_` (with
    /// `pop_est` offered) shows no error; `pop_x`, which nothing matches, does.
    #[test]
    fn calculate_field_reads_the_expression_once_no_suggestion_is_offered() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        app.run("layer.addDataText", json!({"fileName": "pops.csv", "text": "pop_est,name\n1,a\n"})).unwrap();
        app.run("edit.enable", json!({"on": true})).unwrap();
        let id = app.session.project.tables[0].id;
        app.run("ui.dialog", json!({"name": "calculateField", "table": id})).unwrap();
        let mut h = app_harness(app);
        h.run_steps(3);
        h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("cf_expression")));
        h.run();
        // Counted, as the Field box may show `pop_est` too.
        let shown = |h: &egui_kittest::Harness<'static, RustGisApp>| h.query_all_by_role_and_label(Role::Button, "pop_est").count();
        h.event(egui::Event::Text("pop_".into()));
        h.run();
        let offered = shown(&h);
        assert!(h.query_by_label_contains("Invalid:").is_none(), "no error while it is offered");
        h.event(egui::Event::Text("x".into()));
        h.run();
        assert_eq!(shown(&h) + 1, offered, "the field was offered, and no longer is");
        assert!(h.query_by_label_contains("no field named 'pop_x'").is_some(), "the error once nothing is");
        // Offered again, then closed with Escape: the word is read as it is, and the dialog stays.
        h.key_press(egui::Key::Backspace);
        h.run();
        assert_eq!(shown(&h), offered, "offered again");
        assert!(h.query_by_label_contains("Invalid:").is_none(), "no error while it is offered");
        h.key_press(egui::Key::Escape);
        h.run();
        assert_eq!(shown(&h) + 1, offered, "the list closed");
        assert!(h.query_by_label_contains("no field named 'pop_'").is_some(), "the error once the list is closed");
        assert_eq!(h.state().dialogs.open, Some("calculateField"), "Escape took the list, not the dialog");
    }

    // The long stand-in language is only built on Linux.
    #[cfg(target_os = "linux")]
    #[test]
    fn calculate_field_keeps_long_diagnostic_copy_reachable() {
        use egui_kittest::kittest::Queryable;
        struct Restore(bool);
        impl Drop for Restore {
            fn drop(&mut self) {
                crate::i18n::pseudo::set(self.0);
            }
        }
        let _restore = Restore(crate::i18n::pseudo::on());
        crate::i18n::pseudo::set(true);
        for size in [vec2(1280.0, 720.0), vec2(900.0, 560.0), vec2(360.0, 760.0)] {
            let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
            app.run("layer.addDataText", json!({"fileName": "pops.csv", "text": "pop_est,name\n1,a\n"})).unwrap();
            app.run("edit.enable", json!({"on": true})).unwrap();
            let id = app.session.project.tables[0].id;
            app.run("ui.dialog", json!({"name": "calculateField", "table": id})).unwrap();
            let steps = app.session.undo_depth();
            let mut h = app_harness(app);
            h.set_size(size);
            h.run_steps(3);
            h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("cf_expression")));
            h.run();
            let expression = format!("1 {}", "x".repeat(6000));
            h.event(egui::Event::Text(expression.clone()));
            h.run();
            h.get_by_label(crate::i18n::t("Technical details")).click();
            h.run();
            let copy = h.get_by_label(crate::i18n::t("Copy diagnostics")).rect();
            assert!(h.ctx.content_rect().contains_rect(copy), "Copy diagnostics {copy:?} must fit {size:?}");
            let original =
                rustgis_engine::data::query::parse_with_diagnostics(&expression, &h.state().session.project.tables[0].dataset).unwrap_err();
            h.get_by_label(crate::i18n::t("Copy diagnostics")).click();
            let copied = (0..8).any(|_| {
                h.step();
                h.output().platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(t) if t == &original))
            });
            assert!(copied, "copy preserves the complete original at {size:?}");
            assert_eq!(h.state().session.undo_depth(), steps, "invalid typing changes no data");
        }
    }

    /// A call's signature floats over the box, so the error under it stays in view: `sqrt()`
    /// shows both, apart.
    #[test]
    fn calculate_field_keeps_the_error_in_view_under_a_signature() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        app.run("layer.addDataText", json!({"fileName": "pops.csv", "text": "pop_est,name\n1,a\n"})).unwrap();
        app.run("edit.enable", json!({"on": true})).unwrap();
        let id = app.session.project.tables[0].id;
        app.run("ui.dialog", json!({"name": "calculateField", "table": id})).unwrap();
        let mut h = app_harness(app);
        h.run_steps(3);
        h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("cf_expression")));
        h.run();
        h.event(egui::Event::Text("sqrt()".into()));
        h.run();
        h.key_press(egui::Key::ArrowLeft);
        h.run_steps(3);
        let signature = h.get_by_role_and_label(Role::Label, "sqrt(x)").rect();
        let error = h.get_by_label_contains("Invalid:").rect();
        let input = h.get_by_role(Role::TextInput).rect();
        assert!(!signature.intersects(error), "the signature {signature:?} covers the error {error:?}");
        assert!(signature.bottom() <= input.top(), "the signature {signature:?} floats over the box {input:?}");
    }

    /// Live validation and the stored submission error in Calculate Field keep separate
    /// Technical details disclosures so toggling one does not toggle the other.
    #[test]
    fn calculate_field_live_and_stored_diagnostics_toggle_independently() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        app.run("layer.addDataText", json!({"fileName": "pops.csv", "text": "pop_est,name\n1,a\n"})).unwrap();
        app.run("edit.enable", json!({"on": true})).unwrap();
        let id = app.session.project.tables[0].id;
        app.run("ui.dialog", json!({"name": "calculateField", "table": id})).unwrap();
        app.dialogs.text = "1 +".into();
        app.dialogs.error = Some("[error.memory-budget-exceeded] Trace Network: too many points. Select fewer points".into());
        let mut h = app_harness(app);
        h.run_steps(3);
        assert_eq!(h.query_all_by_label("Technical details").count(), 2, "live validation and stored error each show Technical details");
        assert!(h.query_by_label("Trace Network: too many points. Select fewer points").is_some());
        assert!(h.query_by_label_contains("[error.").is_none());
        h.query_all_by_label("Technical details").nth(1).unwrap().click();
        h.run();
        assert_eq!(h.query_all_by_label("Copy diagnostics").count(), 1, "only the clicked disclosure opens");
        assert!(h.query_by_label_contains("[error.memory-budget-exceeded]").is_some());
    }

    /// Select By Attributes' box of several lines suggests as it is typed: Enter takes the field
    /// offered, not Apply; no error while a word is still being chosen; Escape closes the list,
    /// not the dialog.
    #[test]
    fn select_by_attributes_suggests_as_its_clause_is_typed() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("ui.dialog", json!({"name": "selectByAttributes"})).unwrap();
        choose(&mut app, "Countries");
        let mut h = app_harness(app);
        h.run_steps(3);
        // Counted, as the field buttons under the box name them too.
        let shown = |h: &egui_kittest::Harness<'static, RustGisApp>, name: &str| h.query_all_by_role_and_label(Role::Button, name).count();
        let (pop, continent) = (shown(&h, "pop_est"), shown(&h, "continent"));
        h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("sba_where")));
        h.step();
        // Suggestions need a layout frame after processing text input.
        h.event(egui::Event::Text("pop_e".into()));
        h.run_steps(2);
        assert_eq!(shown(&h, "pop_est"), pop + 1, "the field offered");
        assert!(h.query_by_label_contains("Invalid:").is_none(), "no error while it is offered");
        h.key_press(egui::Key::Enter);
        h.step();
        assert_eq!(h.state().dialogs.text, "pop_est");
        assert_eq!(h.state().dialogs.open, Some("selectByAttributes"), "Enter took the field, not Apply");
        assert_eq!(h.state().dialogs.error, None, "and didn't run");
        h.event(egui::Event::Text(" > 1 AND cont".into()));
        h.run_steps(2);
        assert_eq!(shown(&h, "continent"), continent + 1, "offered on");
        h.key_press(egui::Key::Escape);
        h.step();
        assert_eq!(shown(&h, "continent"), continent, "the list closed");
        assert_eq!(h.state().dialogs.open, Some("selectByAttributes"), "Escape took the list, not the dialog");
        assert!(h.query_by_label_contains("Invalid:").is_some(), "the error once the list is closed");
    }

    /// Select By Attributes' Values list: the distinct values of the field last clicked, typed or
    /// put the cursor in; a click writes the comparison with the field, or only the value after an
    /// operator. Read once when the list is opened, not each frame it stays open, and dropped when
    /// the field or the layer changes.
    #[test]
    fn select_by_attributes_values_list_writes_what_it_lists() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("ui.dialog", json!({"name": "selectByAttributes"})).unwrap();
        choose(&mut app, "Countries");
        let mut h = app_harness(app);
        h.run_steps(3);
        // A Values click opens the popup and the next frame places it using its measured size.
        // The background match count can still be running while we check the list.
        let values = |h: &mut egui_kittest::Harness<'static, RustGisApp>| {
            h.get_by_role_and_label(Role::Button, "Values ▾").click();
            h.run_steps(2);
        };
        let pick = |h: &mut egui_kittest::Harness<'static, RustGisApp>, value: &str| {
            h.get_by_role_and_label(Role::Button, value).click();
            h.step();
        };
        // No field chosen yet: it says what to do, as the list has nothing to show.
        values(&mut h);
        assert!(h.query_by_label("Click a field, or put the cursor in one, to list its values").is_some());
        // A field clicked: its values are listed, read once however long the list stays open.
        h.get_by_role_and_label(Role::Button, "continent").click();
        h.step();
        assert!(h.query_by_label("Click a field, or put the cursor in one, to list its values").is_none(), "said no more");
        // The button wrote the field into the box, and the box is not cleared: the value adds the
        // comparison to it, not the field again.
        assert_eq!(h.state().dialogs.text, "continent ");
        values(&mut h);
        h.run_steps(5);
        assert_eq!(h.state().dialogs.values.reads, 1);
        assert!(h.query_by_label_contains("evenly spread").is_none() && h.query_by_label_contains("read for the view").is_none());
        pick(&mut h, "'Asia'");
        assert_eq!(h.state().dialogs.text, "continent = 'Asia' ", "the comparison, the value quoted");
        assert!(h.query_by_role_and_label(Role::Button, "'Africa'").is_none(), "the list closed");
        // Opened again for the same field: the values are kept.
        values(&mut h);
        assert_eq!(h.state().dialogs.values.reads, 1, "kept while the dialog stays on the field");
        // After an operator only the value goes.
        h.state_mut().dialogs.text = "continent <> ".into();
        pick(&mut h, "'Africa'");
        assert_eq!(h.state().dialogs.text, "continent <> 'Africa' ");
        h.state_mut().dialogs.text = "name IN (".into();
        values(&mut h);
        pick(&mut h, "'Asia'");
        assert_eq!(h.state().dialogs.text, "name IN ('Asia') ", "a list of one, closed so the clause reads");
        // Another field reads its own values.
        h.get_by_role_and_label(Role::Button, "name").click();
        h.step();
        h.state_mut().dialogs.text.clear();
        values(&mut h);
        assert_eq!(h.state().dialogs.values.reads, 2);
        assert!(h.query_by_role_and_label(Role::Button, "'Asia'").is_none(), "not the last field's values");
        // Another layer has no field chosen: the list is dropped with the layer.
        h.key_press(egui::Key::Escape);
        h.step();
        choose(h.state_mut(), "Cities");
        h.run_steps(2);
        values(&mut h);
        assert!(h.query_by_label("Click a field, or put the cursor in one, to list its values").is_some());
        // Dropped with the dialog.
        choose(h.state_mut(), "Countries");
        h.run_steps(2);
        h.get_by_role_and_label(Role::Button, "continent").click();
        h.step();
        values(&mut h);
        assert_eq!(h.state().dialogs.values.reads, 3);
        h.key_press(egui::Key::Escape);
        h.step();
        h.get_by_role_and_label(Role::Button, "Cancel").click();
        h.step();
        assert_eq!((h.state().dialogs.open, h.state().dialogs.values.reads), (None, 0));
    }

    /// The value goes where the cursor was that the field came from, not at the end of the clause.
    #[test]
    fn select_by_attributes_values_list_fills_the_gap_at_the_cursor() {
        use egui::accesskit::Role;
        use egui::text::{CCursor, CCursorRange};
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("ui.dialog", json!({"name": "selectByAttributes"})).unwrap();
        choose(&mut app, "Countries");
        let mut h = app_harness(app);
        h.run_steps(3);
        let id = egui::Id::unique("sba_where");
        h.state_mut().dialogs.text = "continent =  AND pop_est > 1".into();
        h.ctx.memory_mut(|m| m.request_focus(id));
        h.step();
        let mut state = egui::widgets::text_edit::TextEditState::load(&h.ctx, id).unwrap_or_default();
        state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(12))));
        state.store(&h.ctx, id);
        h.step();
        h.get_by_role_and_label(Role::Button, "Values ▾").click();
        h.run_steps(2);
        h.get_by_role_and_label(Role::Button, "'Asia'").click();
        h.step();
        assert_eq!(h.state().dialogs.text, "continent = 'Asia' AND pop_est > 1", "the gap filled, the rest kept");
    }

    /// Compared with something computed (`upper(name) = ▮`), there is no field to list: not the one
    /// clicked before.
    #[test]
    fn select_by_attributes_values_list_lists_nothing_beside_a_computed_left_side() {
        use egui::accesskit::Role;
        use egui::text::{CCursor, CCursorRange};
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("ui.dialog", json!({"name": "selectByAttributes"})).unwrap();
        choose(&mut app, "Countries");
        let mut h = app_harness(app);
        h.run_steps(3);
        h.get_by_role_and_label(Role::Button, "continent").click();
        h.step();
        let id = egui::Id::unique("sba_where");
        h.state_mut().dialogs.text = "upper(name) = ".into();
        h.ctx.memory_mut(|m| m.request_focus(id));
        h.step();
        let mut state = egui::widgets::text_edit::TextEditState::load(&h.ctx, id).unwrap_or_default();
        state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(14))));
        state.store(&h.ctx, id);
        h.step();
        h.get_by_role_and_label(Role::Button, "Values ▾").click();
        h.run_steps(2);
        assert!(h.query_by_label("Click a field, or put the cursor in one, to list its values").is_some(), "no field chosen");
        assert!(h.query_by_role_and_label(Role::Button, "'Asia'").is_none(), "continent isn't listed");
    }

    /// The list stays as it was read while it is open: rows that change under it (a streamed
    /// layer's next view) don't change what Enter takes. Opened again, it reads the rows then.
    #[test]
    fn select_by_attributes_values_list_does_not_change_while_open() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::Value;
        let mut app = RustGisApp::with_sample();
        app.run("ui.dialog", json!({"name": "selectByAttributes"})).unwrap();
        choose(&mut app, "Countries");
        let mut h = app_harness(app);
        h.run_steps(3);
        let layer = |h: &egui_kittest::Harness<'static, RustGisApp>| {
            h.state().session.map().layer_by_name("Countries").map(|l| (l.id, l.dataset.clone()))
        };
        let (id, ds) = layer(&h).unwrap();
        let field = ds.fields.iter().position(|f| f.name == "continent").unwrap();
        let first =
            rustgis_engine::data::query::field_values(&ds, field, rustgis_engine::data::query::VALUES_READ).values[0].written.clone();
        h.get_by_role_and_label(Role::Button, "continent").click();
        h.step();
        h.state_mut().dialogs.text.clear();
        h.get_by_role_and_label(Role::Button, "Values ▾").click();
        h.run_steps(2);
        assert_eq!(h.state().dialogs.values.reads, 1);
        // A new value that sorts before the rest arrives while the list is open.
        let mut attrs = vec![Value::Null; ds.fields.len()];
        attrs[field] = Value::Text("Aaa".into());
        h.state_mut().session.map_mut().layer_mut(id).unwrap().dataset.push(None, attrs);
        h.run_steps(3);
        assert!(h.query_by_role_and_label(Role::Button, "'Aaa'").is_none(), "the list is as it was opened");
        assert_eq!(h.state().dialogs.values.reads, 1, "not read again while open");
        h.key_press(egui::Key::Enter);
        h.step();
        assert_eq!(h.state().dialogs.text, format!("continent = {first} "), "Enter takes the value that was highlighted");
        // Opened again: the rows now.
        h.state_mut().dialogs.text.clear();
        h.get_by_role_and_label(Role::Button, "Values ▾").click();
        h.run_steps(2);
        assert_eq!(h.state().dialogs.values.reads, 2);
        assert!(h.query_by_role_and_label(Role::Button, "'Aaa'").is_some(), "read again on the next opening");
    }

    /// A value with a `%` or `_` after `LIKE` is not written, and the box says why.
    #[test]
    fn select_by_attributes_values_list_says_why_a_wildcard_value_is_not_added_after_like() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let features = ["a_b", "plain"]
            .iter()
            .map(|n| json!({"type": "Feature", "geometry": {"type": "Point", "coordinates": [0, 0]}, "properties": {"name": n}}));
        let text = json!({"type": "FeatureCollection", "features": features.collect::<Vec<_>>()}).to_string();
        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        app.run("layer.addDataText", json!({"fileName": "people.geojson", "text": text})).unwrap();
        app.run("ui.dialog", json!({"name": "selectByAttributes"})).unwrap();
        let mut h = app_harness(app);
        h.run_steps(3);
        // The match count repaints independently. Wait only for the requested menu entry.
        let pick_value = |h: &mut egui_kittest::Harness<'static, RustGisApp>, value: &str| {
            h.get_by_role_and_label(Role::Button, "Values ▾").click();
            for _ in 0..10 {
                h.step();
                if h.query_by_role_and_label(Role::Button, value).is_some() {
                    break;
                }
            }
            h.get_by_role_and_label(Role::Button, value).click();
            h.step();
        };
        h.get_by_role_and_label(Role::Button, "name").click();
        h.step();
        h.state_mut().dialogs.text = "name LIKE ".into();
        pick_value(&mut h, "'a_b'");
        assert_eq!(h.state().dialogs.text, "name LIKE ", "nothing written");
        assert!(h.query_by_label_contains("matches more than itself").is_some(), "and it says why");
        // Another value goes in, and the note goes.
        pick_value(&mut h, "'plain'");
        assert_eq!(h.state().dialogs.text, "name LIKE 'plain' ");
        assert!(h.query_by_label_contains("matches more than itself").is_none());
    }

    /// A field typed in the box is the one listed, as one clicked is.
    #[test]
    fn select_by_attributes_values_list_follows_the_field_typed() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("ui.dialog", json!({"name": "selectByAttributes"})).unwrap();
        choose(&mut app, "Countries");
        let mut h = app_harness(app);
        h.run_steps(3);
        // Process each input even while the background match count requests repaints.
        h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("sba_where")));
        h.step();
        h.event(egui::Event::Text("continent".into()));
        h.step();
        h.event(egui::Event::Text(" = ".into()));
        h.step();
        h.get_by_role_and_label(Role::Button, "Values ▾").click();
        for _ in 0..10 {
            h.step();
            if h.query_by_role_and_label(Role::Button, "'Asia'").is_some() {
                break;
            }
        }
        h.get_by_role_and_label(Role::Button, "'Asia'").click();
        h.step();
        assert_eq!(h.state().dialogs.text, "continent = 'Asia' ", "the operator typed, only the value added");
    }

    /// A value holding a single quote is written with it doubled, and the clause picks the row.
    /// A list of values read from a sample says so (`read` of `of` features), a streamed layer's
    /// says they are of the features in view, and the whole of a layer says nothing.
    #[test]
    fn select_by_attributes_values_list_quotes_values_and_says_where_they_come_from() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let points = |names: Vec<String>| {
            let features = names.iter().enumerate().map(
                |(i, n)| json!({"type": "Feature", "geometry": {"type": "Point", "coordinates": [i % 90, 0]}, "properties": {"name": n}}),
            );
            json!({"type": "FeatureCollection", "features": features.collect::<Vec<_>>()}).to_string()
        };
        let open = |text: String| {
            let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
            app.run("layer.addDataText", json!({"fileName": "people.geojson", "text": text})).unwrap();
            app.run("ui.dialog", json!({"name": "selectByAttributes"})).unwrap();
            let mut h = app_harness(app);
            h.run_steps(3);
            h.get_by_role_and_label(Role::Button, "name").click();
            h.step();
            h.state_mut().dialogs.text.clear();
            h.get_by_role_and_label(Role::Button, "Values ▾").click();
            h.run_steps(2);
            h
        };
        let mut h = open(points(vec!["O'Brien".into(), "Paul".into()]));
        h.get_by_role_and_label(Role::Button, "'O''Brien'").click();
        h.step();
        let text = h.state().dialogs.text.clone();
        assert_eq!(text, "name = 'O''Brien' ");
        let layer = h.state().session.map().layer_by_name(&h.state().dialogs.layer).map(|l| l.dataset.clone());
        let layer = layer.unwrap();
        assert_eq!(rustgis_engine::data::query::select(&text, &layer), Ok(vec![0]), "the clause picks the feature it was made from");

        // All of the layer: nothing said. As a streamed layer's view: said.
        let mut h = open(points(vec!["a".into(), "b".into(), "a".into()]));
        assert!(h.query_by_label_contains("evenly spread").is_none() && h.query_by_label_contains("read for the view").is_none());
        let id = h.state().session.map().layer_by_name(&h.state().dialogs.layer).map(|l| l.id).unwrap();
        h.state_mut().session.map_mut().layer_mut(id).unwrap().dataset.windowed = true;
        // The list stays as it was read while it is open; opened again, it says so.
        h.get_by_role_and_label(Role::Button, "Values ▾").click();
        h.run_steps(2);
        h.get_by_role_and_label(Role::Button, "Values ▾").click();
        h.run_steps(2);
        assert!(h.query_by_label("Values of the 3 features read for the view").is_some());

        // More features than are read: a sample, and how much of it.
        let names = (0..rustgis_engine::data::query::VALUES_READ + 50).map(|i| format!("n{}", i % 7)).collect();
        let h = open(points(names));
        let layer = h.state().session.map().layer_by_name(&h.state().dialogs.layer).map(|l| l.dataset.clone()).unwrap();
        let got = rustgis_engine::data::query::field_values(&layer, 0, rustgis_engine::data::query::VALUES_READ);
        assert!(got.read < got.of, "a sample was read");
        let said = format!("Values of {} of {} features, evenly spread", got.read, got.of);
        assert!(h.query_by_label(&said).is_some(), "the list says {said:?}");
    }

    /// Calculate Field previews what it would write (#2817): the first three rows of a table, as
    /// the field holds them, with what writing them loses; nothing for an expression that doesn't
    /// read, or while a suggestion is offered.
    #[test]
    fn calculate_field_previews_the_first_rows_of_a_table() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        app.run("layer.addDataText", json!({"fileName": "pops.csv", "text": "pop,n\n2.5,1\n4,2\n6,3\n8,4\n"})).unwrap();
        let id = app.session.project.tables[0].id;
        app.run("ui.dialog", json!({"name": "calculateField", "table": id})).unwrap();
        app.dialogs.a = "pop".into();
        app.dialogs.text = "pop * 2".into();
        let mut h = app_harness(app);
        h.run_steps(3);
        assert!(h.query_by_label("Preview: 5 · 8 · 12").is_some(), "the first three rows");
        // As the field holds it: a whole-number field drops the fraction, and says so.
        h.state_mut().dialogs.a = "n".into();
        h.state_mut().dialogs.text = "pop".into();
        h.run_steps(2);
        assert!(h.query_by_label("Preview: 2 (fraction dropped) · 4 · 6").is_some(), "the field's own values");
        // An error in a row is said in place of the value.
        h.state_mut().dialogs.text = "1 / (pop - 4)".into();
        h.run_steps(2);
        assert!(
            h.query_by_label("Preview: 0 (fraction dropped) · <Null> (a division by zero) · 0 (fraction dropped)").is_some(),
            "the error said in its row"
        );
        // An expression that doesn't read: its error, no preview.
        h.state_mut().dialogs.text = "nosuch".into();
        h.run_steps(2);
        assert!(h.query_by_label_contains("no field named 'nosuch'").is_some());
        assert!(h.query_by_label_contains("Preview:").is_none(), "no preview of what doesn't read");
        // While a suggestion is offered: neither.
        h.state_mut().dialogs.text.clear();
        h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("cf_expression")));
        h.run();
        h.event(egui::Event::Text("po".into()));
        h.run();
        assert!(h.query_by_label_contains("Preview:").is_none(), "no preview while a word is chosen");
    }

    /// On a layer, the preview reads the first three selected rows (a selection is kept in the
    /// table's order) the layer has, or the first three rows when none is selected (#2817); an
    /// empty layer has no preview.
    #[test]
    fn calculate_field_previews_the_selected_rows_of_a_layer() {
        use egui_kittest::kittest::Queryable;
        let point = |v: i64| json!({"type": "Feature", "geometry": {"type": "Point", "coordinates": [v, v]}, "properties": {"v": v}});
        let points = json!({"type": "FeatureCollection", "features": (1..=5).map(point).collect::<Vec<_>>()});
        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        app.run("layer.addDataText", json!({"fileName": "points.geojson", "text": points.to_string()})).unwrap();
        let id = app.session.active_layer.unwrap();
        app.session.map_mut().layer_mut(id).unwrap().selection = vec![1, 2, 3, 4];
        app.run("ui.dialog", json!({"name": "calculateField"})).unwrap();
        app.dialogs.a = "v".into();
        app.dialogs.text = "v * 10".into();
        let mut h = app_harness(app);
        h.run_steps(3);
        assert!(h.query_by_label("Preview: 20 · 30 · 40").is_some(), "the first three selected");
        // A selected row the layer doesn't have gets nothing written, so it takes no place.
        h.state_mut().session.map_mut().layer_mut(id).unwrap().selection = vec![9, 2, 3, 4];
        h.run_steps(2);
        assert!(h.query_by_label("Preview: 30 · 40 · 50").is_some(), "three rows the layer has");
        h.state_mut().session.map_mut().layer_mut(id).unwrap().selection.clear();
        h.run_steps(2);
        assert!(h.query_by_label("Preview: 10 · 20 · 30").is_some(), "the first three rows");
        h.state_mut().session.map_mut().layer_mut(id).unwrap().dataset.features.truncate_rows(0);
        h.run_steps(2);
        assert!(h.query_by_label_contains("Preview:").is_none(), "no rows, no preview");
    }

    /// On a layer with checks, the preview says which rows the edit would be refused for, in the
    /// run's words (#2837): here the field's domain, 0 to 30.
    #[test]
    fn calculate_field_preview_says_the_rows_a_layers_checks_refuse() {
        use egui_kittest::kittest::Queryable;
        let point = |v: i64| json!({"type": "Feature", "geometry": {"type": "Point", "coordinates": [v, v]}, "properties": {"v": v}});
        let points = json!({"type": "FeatureCollection", "features": (1..=3).map(point).collect::<Vec<_>>()});
        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        app.run("layer.addDataText", json!({"fileName": "points.geojson", "text": points.to_string()})).unwrap();
        app.run("data.domain", json!({"layer": "points", "field": "v", "min": 0, "max": 30})).unwrap();
        app.run("ui.dialog", json!({"name": "calculateField"})).unwrap();
        app.dialogs.a = "v".into();
        app.dialogs.text = "v * 15".into();
        let mut h = app_harness(app);
        h.run_steps(3);
        assert!(h.query_by_label("Preview: 15 · 30 · 45 (refused: 45 isn't allowed in v (its domain))").is_some(), "the third refused");
    }

    /// A square with sides of `side` metres, its corner at (`x`, 5 400 000) in UTM zone 31N; one
    /// at 1e9 m east has no place in longitude/latitude.
    fn utm_square(x: f64, side: f64) -> rustgis_engine::data::Geometry {
        use rustgis_engine::data::{Coord, Geometry};
        let y = 5_400_000.0;
        let ring = [(x, y), (x, y + side), (x + side, y + side), (x + side, y), (x, y)];
        Geometry::Polygon(vec![vec![ring.map(|(x, y)| Coord::new(x, y)).to_vec()]])
    }

    /// Calculate Field with `$area` on five squares of different sizes held in UTM zone 31N, in
    /// the app harness, and the layer's id.
    fn area_ready() -> (egui_kittest::Harness<'static, RustGisApp>, u32) {
        use rustgis_engine::data::{Dataset, Field, FieldType, GeometryType, Value, raster::Crs};
        let fields = vec![Field::new("n", FieldType::Double), Field::new("whole", FieldType::Integer)];
        let mut ds = Dataset::new("squares", GeometryType::Polygon, fields);
        for i in 1..=5 {
            let i = f64::from(i);
            ds.push(Some(utm_square(400_000.0 + i * 1000.0, i * 100.0)), vec![Value::Float(i), Value::Int(0)]);
        }
        let utm = Crs::from_epsg(32631).unwrap();
        (ds.held_in, ds.crs) = (utm, Some(utm));
        let mut session = Session::new(rustgis_engine::Project::default());
        let id = session.map_mut().add_dataset(ds);
        session.active_layer = Some(id);
        let mut app = RustGisApp::new(session);
        app.run("ui.dialog", json!({"name": "calculateField"})).unwrap();
        app.dialogs.a = "n".into();
        app.dialogs.text = "$area".into();
        let mut h = app_harness(app);
        h.run_steps(3);
        (h, id)
    }

    /// The preview line for what the dialog holds now, worked out afresh over `rows`.
    fn fresh_preview(app: &RustGisApp, id: u32, rows: &[usize]) -> String {
        let l = app.session.map().layer(id).unwrap();
        let field = l.dataset.field_index(&app.dialogs.a).unwrap();
        let design = Some(&l.design);
        let preview = rustgis_engine::cmd::edit::preview_calculation(&app.dialogs.text, &l.dataset, field, rows, design).unwrap();
        super::calculation_preview(&preview)
    }

    /// The preview of an expression that reads areas is always the one for the layer as it is:
    /// after another expression, selection, field, geometry, check, field name or coordinate
    /// system, and it says a place that can't be measured in a row it doesn't show.
    #[test]
    fn calculate_field_area_preview_follows_the_layer() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::raster::Crs;
        let (mut h, id) = area_ready();
        let mut before = String::new();
        let mut follows = |h: &mut egui_kittest::Harness<'static, RustGisApp>, rows: &[usize], what: &str| {
            h.run_steps(2);
            let line = fresh_preview(h.state(), id, rows);
            assert_ne!(line, before, "{what} changes the preview");
            assert!(h.query_by_label(&line).is_some(), "{what}: {line}");
            before = line;
        };
        follows(&mut h, &[0, 1, 2], "the first rows");
        h.state_mut().dialogs.text = "$area * 2".into();
        follows(&mut h, &[0, 1, 2], "another expression");
        h.state_mut().session.map_mut().layer_mut(id).unwrap().selection = vec![3, 4];
        follows(&mut h, &[3, 4], "a selection");
        h.state_mut().dialogs.a = "whole".into();
        follows(&mut h, &[3, 4], "another field");
        let reshape = |h: &mut egui_kittest::Harness<'static, RustGisApp>, row: usize, x: f64, side: f64| {
            let l = h.state_mut().session.map_mut().layer_mut(id).unwrap();
            l.dataset.features.set_geometry(row, Some(utm_square(x, side)), &mut rustgis_data::ZmDrops::default()).unwrap();
        };
        reshape(&mut h, 3, 404_000.0, 50.0);
        follows(&mut h, &[3, 4], "a geometry edit");
        h.state_mut().session.run("data.domain", &json!({"layer": "squares", "field": "whole", "min": 0, "max": 10})).unwrap();
        follows(&mut h, &[3, 4], "a check");
        // Row 0 isn't previewed, but its area is read by the whole layer's check.
        reshape(&mut h, 0, 1e9, 100.0);
        h.run_steps(2);
        assert!(h.query_by_label_contains("area can't be measured for 1 feature(s)").is_some(), "a place that can't be measured is said");
        assert!(h.query_by_label_contains("Preview:").is_none());
        reshape(&mut h, 0, 401_000.0, 100.0);
        h.run_steps(2);
        assert!(h.query_by_label_contains("area can't be measured").is_none(), "and no longer once it is mended");
        assert!(h.query_by_label(&fresh_preview(h.state(), id, &[3, 4])).is_some());
        h.state_mut().session.map_mut().layer_mut(id).unwrap().dataset.held_in = Crs::WebMercator;
        follows(&mut h, &[3, 4], "another coordinate system");
        h.state_mut().dialogs.text = "n + 1".into();
        follows(&mut h, &[3, 4], "a field");
        h.state_mut().session.map_mut().layer_mut(id).unwrap().dataset.fields[0].name = "m".into();
        h.run_steps(2);
        assert!(h.query_by_label_contains("no field named 'n'").is_some(), "a field renamed no longer reads");
    }

    /// The expression is read once for its text and layer, not once per frame: an area is looked
    /// for in every geometry of the layer. The selection and the field don't read it again; the
    /// rows, the coordinate system and the text do.
    #[test]
    fn calculate_field_reads_its_expression_once_per_change_not_per_frame() {
        use egui_kittest::kittest::Queryable;
        let (mut h, id) = area_ready();
        assert_eq!(h.state().dialogs.calculation.reads, 1);
        h.run_steps(10);
        for x in [200.0, 300.0, 250.0] {
            h.hover_at(egui::pos2(x, 300.0));
            h.step();
        }
        assert_eq!(h.state().dialogs.calculation.reads, 1, "not read again by frames");
        h.state_mut().session.map_mut().layer_mut(id).unwrap().selection = vec![3, 4];
        h.run_steps(3);
        assert!(h.query_by_label(&fresh_preview(h.state(), id, &[3, 4])).is_some(), "the rows selected");
        h.state_mut().dialogs.a = "whole".into();
        h.run_steps(3);
        assert_eq!(h.state().dialogs.calculation.reads, 1, "nor by another selection or field");
        h.state_mut().dialogs.text = "area('ha')".into();
        h.run_steps(3);
        assert_eq!(h.state().dialogs.calculation.reads, 2, "another expression");
        let far = Some(utm_square(1e9, 100.0));
        h.state_mut()
            .session
            .map_mut()
            .layer_mut(id)
            .unwrap()
            .dataset
            .features
            .set_geometry(0, far, &mut rustgis_data::ZmDrops::default())
            .unwrap();
        h.run_steps(3);
        assert_eq!(h.state().dialogs.calculation.reads, 3, "a geometry edit");
        assert!(h.query_by_label_contains("area can't be measured").is_some());
        // One that doesn't read is kept too, with or without a field to write.
        h.state_mut().dialogs.a.clear();
        h.run_steps(3);
        assert!(h.query_by_label_contains("area can't be measured").is_some());
        assert_eq!(h.state().dialogs.calculation.reads, 3, "its error kept between frames");
        h.state_mut().session.map_mut().layer_mut(id).unwrap().dataset.held_in = rustgis_engine::data::raster::Crs::WebMercator;
        h.run_steps(3);
        assert_eq!(h.state().dialogs.calculation.reads, 4, "another coordinate system");
    }

    /// A refused row's value is followed by what refuses it, after what writing it loses.
    #[test]
    fn a_calculation_preview_says_a_refusal_after_a_loss() {
        use rustgis_engine::cmd::edit::{CalculationPreview, PreviewLoss};
        use rustgis_engine::data::Value;
        let refused = Some("the edit breaks the rule Even (v % 2 = 0)".to_string());
        let rows = [
            CalculationPreview { row: 0, value: Value::Int(2), lost: Some(PreviewLoss::Fraction), refused: refused.clone() },
            CalculationPreview { row: 1, value: Value::Int(4), lost: None, refused: None },
        ];
        assert_eq!(
            super::calculation_preview(&rows),
            "Preview: 2 (fraction dropped) (refused: the edit breaks the rule Even (v % 2 = 0)) · 4"
        );
        // A refusal quoting a value keeps to one line too, and a long one is cut in its middle, so
        // the check that refuses it, at its end, stays (#2837).
        let quoted = format!("a\nb{} isn't allowed in v (its domain)", "x".repeat(10_000));
        let row = CalculationPreview { row: 0, value: Value::Int(1), lost: None, refused: Some(quoted) };
        let line = super::calculation_preview(&[row]);
        assert!(line.starts_with("Preview: 1 (refused: a b"), "{line}");
        assert!(line.ends_with("x isn't allowed in v (its domain))") && line.contains('…'), "{line}");
        assert!(!line.contains('\n') && line.chars().count() < 200, "{line}");
    }

    /// A text value in the preview breaks no line (#2817): a line break (Unicode's line and
    /// paragraph separators too) or tab in it reads as a space, and a long one is cut at forty
    /// characters.
    #[test]
    fn a_calculation_preview_stays_on_one_line() {
        use rustgis_engine::cmd::edit::CalculationPreview;
        use rustgis_engine::data::Value;
        let row = |value: Value| CalculationPreview { row: 0, value, lost: None, refused: None };
        assert_eq!(
            super::calculation_preview(&[row(Value::Text("a\nb\tc\u{2028}d\u{2029}e".into())), row(Value::Int(7))]),
            "Preview: a b c d e · 7"
        );
        let long = format!("{}\n{}", "x".repeat(39), "y".repeat(10_000));
        assert_eq!(super::calculation_preview(&[row(Value::Text(long))]), format!("Preview: {} …", "x".repeat(39)));
    }

    /// The app in a harness, its fonts installed on the first pass (the dialog draws on the next).
    fn app_harness(app: RustGisApp) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut fonts = false;
        egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let ctx = ui.ctx().clone();
                super::show(app, &ctx);
            },
            app,
        )
    }

    /// CRS typing leaves the column choices alone; committing updates defaults, while explicit
    /// X/Y and None selections survive both Enter and focus loss.
    #[test]
    fn delimited_columns_follow_committed_crs_without_replacing_picks() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        for pick in [None, Some("chosen_x"), Some("None")] {
            let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
            open_csv(
                &mut app,
                "points.csv",
                CsvSource::Bytes(b"X,Y,Longitude,Latitude,chosen_x,chosen_y\n1000000,200000,-74,40,1000001,200001\n".to_vec()),
            )
            .unwrap();
            let mut h = app_harness(app);
            h.run_steps(3);
            assert_eq!((&*h.state().dialogs.a, &*h.state().dialogs.b), ("Longitude", "Latitude"));
            if let Some(pick) = pick {
                h.get_by_role_and_label(Role::ComboBox, "X column").click();
                h.run_steps(2);
                h.get_by_role_and_label(Role::Button, pick).click();
                h.run_steps(2);
                if pick == "chosen_x" {
                    h.get_by_role_and_label(Role::ComboBox, "Y column").click();
                    h.run_steps(2);
                    h.get_by_role_and_label(Role::Button, "chosen_y").click();
                    h.run_steps(2);
                }
            }
            let before = (h.state().dialogs.a.clone(), h.state().dialogs.b.clone());
            h.get_by_role_and_label(Role::TextInput, "Coordinate system").click();
            h.run_steps(2);
            h.event(egui::Event::Text("EPSG:2263".into()));
            h.run_steps(2);
            assert_eq!(h.state().dialogs.text, "EPSG:2263");
            assert_eq!((&h.state().dialogs.a, &h.state().dialogs.b), (&before.0, &before.1), "typing must not recompute defaults");
            h.key_press(if pick == Some("None") { egui::Key::Tab } else { egui::Key::Enter });
            h.run_steps(2);
            let expected = if pick.is_none() { ("X", "Y") } else { (before.0.as_str(), before.1.as_str()) };
            assert_eq!((&*h.state().dialogs.a, &*h.state().dialogs.b), expected, "pick {pick:?}");
            // Pressing Enter in the coordinate-system box commits the CRS edit without submitting Add.
            assert_eq!(h.state().dialogs.open, Some("addCsv"));
            assert!(h.state().session.map().layers.is_empty());
            assert!(h.state().dialogs.error.is_none());
        }
    }

    /// The dialog previews the first thousand rows and only submits explicit column picks.
    #[test]
    fn delimited_suggestions_use_whole_file_inference_until_picked() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut csv = String::from("Longitude,Latitude,X,Y\n");
        csv.push_str(&"-93,44,20,40\n".repeat(1_000));
        csv.push_str(",,21,41\n");
        for explicit in [false, true] {
            let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
            open_csv(&mut app, "points.csv", CsvSource::Bytes(csv.as_bytes().to_vec())).unwrap();
            let mut h = app_harness(app);
            h.run_steps(3);
            assert_eq!((&*h.state().dialogs.a, &*h.state().dialogs.b), ("Longitude", "Latitude"));
            assert_eq!(h.get_by_role_and_label(Role::ComboBox, "X column").value().as_deref(), Some("Automatic"));
            if explicit {
                h.get_by_role_and_label(Role::ComboBox, "X column").click();
                h.run_steps(2);
                h.get_by_role_and_label(Role::Button, "Longitude").click();
                h.run_steps(2);
                assert_eq!(h.get_by_role_and_label(Role::ComboBox, "X column").value().as_deref(), Some("Longitude"));
            }
            h.get_by_label("Add").click();
            h.run_steps(3);
            assert!(h.state().dialogs.error.is_none(), "{:?}", h.state().dialogs.error);
            let features = &h.state().session.map().layers.last().unwrap().dataset.features;
            assert_eq!(features.len(), 1_001);
            assert_eq!(features.last().unwrap().geometry.is_some(), !explicit);
        }
    }

    /// The map stamp Add From Service checks: the UI changes the map through `map_mut` and
    /// `layer_mut`, which leave the session revision alone, so the stamp follows a layer, its
    /// source and a tile layer's address.
    #[test]
    fn the_map_stamp_follows_the_map() {
        let mut map = rustgis_engine::map::Map::new("Map");
        let empty = map_stamp(&map);
        let mut ds = rustgis_engine::data::Dataset::new("Roads", rustgis_engine::data::GeometryType::Polyline, Vec::new());
        ds.source = Some("https://h/items?f=json".into());
        map.layers.push(rustgis_engine::map::Layer::new(1, ds));
        let listed = map_stamp(&map);
        assert_ne!(empty, listed);
        map.layers[0].dataset.source = Some("https://h/items?f=json&api_key=k".into());
        assert_ne!(listed, map_stamp(&map));
        let sourced = map_stamp(&map);
        map.tiles.push(rustgis_engine::map::TileLayer::new("T", rustgis_engine::map::TileKind::Raster, "https://h/{z}/{x}/{y}.png"));
        assert_ne!(sourced, map_stamp(&map));
        let tiled = map_stamp(&map);
        map.tiles[0].url = "https://h/other/{z}/{x}/{y}.png".into();
        assert_ne!(tiled, map_stamp(&map));
    }

    /// The web app's Export Features offers FlatGeobuf and leaves GeoPackage to the desktop.
    /// Open the dialog's Format list to check the choices users see.
    #[test]
    fn the_web_export_dialog_offers_flatgeobuf_but_no_geopackage() {
        use egui_kittest::kittest::Queryable;
        for web in [true, false] {
            let mut app = RustGisApp::with_sample();
            if web {
                app = app.with_services(crate::Services { download: Some(Box::new(|_, _| Ok(()))), ..Default::default() });
            }
            app.session.active_layer = app.session.map().layers.first().map(|l| l.id);
            app.run("ui.dialog", json!({"name": "exportLayer"})).unwrap();
            let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).with_max_steps(64).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
            h.run_steps(4);
            h.get_by_label("Format").click();
            h.run_steps(4);
            let offered = |label: &str| h.query_all_by_label(label).count() > 0;
            assert!(offered("GeoParquet") && offered("KML"), "web {web}: the Format list is open");
            assert!(offered("FlatGeobuf"), "web {web}");
            assert_eq!(offered("GeoPackage"), !web, "web {web}");
        }
        let web: Vec<&str> = export_formats(true).map(|(_, e)| e).collect();
        assert_eq!(web, ["geojson", "parquet", "shp", "fgb", "csv", "kml", "kmz", "gpx", "xlsx"]);
    }

    /// Export Features writes a PostGIS table on the desktop (#4886): what the dialog asks for, and
    /// what stops it before a database is reached. The web app doesn't offer it.
    #[test]
    fn export_features_writes_a_new_postgis_table() {
        use egui_kittest::kittest::Queryable;
        let shown = |app: RustGisApp| {
            let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).with_max_steps(64).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
            h.run_steps(4);
            h
        };
        let mut web =
            RustGisApp::with_sample().with_services(crate::Services { download: Some(Box::new(|_, _| Ok(()))), ..Default::default() });
        web.session.active_layer = web.session.map().layers.first().map(|l| l.id);
        web.run("ui.dialog", json!({"name": "exportLayer"})).unwrap();
        let mut h = shown(web);
        h.get_by_label("Format").click();
        h.run_steps(4);
        assert_eq!(h.query_all_by_label("PostGIS").count(), 0, "the web app has no PostGIS");

        let mut app = RustGisApp::with_sample();
        let id = app.session.map().layer_by_name("Cities").unwrap().id;
        app.run("layer.rename", json!({"layer": id, "name": "2026 Big Cities"})).unwrap();
        app.session.active_layer = Some(id);
        app.run("ui.dialog", json!({"name": "exportLayer"})).unwrap();
        let mut h = shown(app);
        h.get_by_label("Format").click();
        h.run_steps(4);
        h.get_by_label("PostGIS").click();
        h.run_steps(4);
        assert_eq!(h.state().dialogs.mode, POSTGIS);
        // Another layer selected while the dialog is open: the dialog's is the one exported.
        h.state_mut().session.active_layer = h.state().session.map().layer_by_name("Lakes").map(|l| l.id);
        let asked = postgis_export(h.state()).unwrap();
        let expected = json!({"layer": id, "table": "_2026_big_cities", "schema": "public", "replace": false, "selectedOnly": false});
        assert_eq!(asked, expected);
        h.get_by_label("Into").click();
        h.run_steps(4);
        h.get_by_label("A table replaced in PostGIS").click();
        h.run_steps(4);
        assert_eq!(postgis_export(h.state()).unwrap()["replace"], json!(true));
        // No connection yet, and none typed: said, with the dialog open and nothing started.
        h.get_by_label("Connection");
        h.get_by_label("Password");
        let export = |h: &mut egui_kittest::Harness<'_, RustGisApp>| {
            h.get_by_role_and_label(egui::accesskit::Role::Button, "Export").click();
            h.run_steps(4);
            assert_eq!(h.state().dialogs.open, Some("exportLayer"));
            assert!(h.state().export_job.is_none());
            h.state().dialogs.error.clone().unwrap_or_default()
        };
        assert_eq!(export(&mut h), "Give the connection of a PostGIS database");
        // What the export lacks comes before the connection: nothing selected, or no table name.
        h.state_mut().dialogs.a = "host=127.0.0.1 port=1 dbname=gis user=u".into();
        h.state_mut().dialogs.b = "secret".into();
        h.state_mut().dialogs.selected_only = true;
        assert!(export(&mut h).contains("no features are selected"));
        h.state_mut().dialogs.selected_only = false;
        let table = std::mem::take(&mut h.state_mut().dialogs.d);
        assert_eq!(export(&mut h), "Give the table a name");
        h.state_mut().dialogs.d = "gis.cities".into();
        assert!(export(&mut h).contains("table: 'gis.cities' isn't a name PostgreSQL takes"));
        h.state_mut().dialogs.d = table;
        h.state_mut().dialogs.c = " ".into();
        assert_eq!(export(&mut h), "Give the schema of the table");
        h.state_mut().dialogs.c = "s".repeat(64);
        assert!(export(&mut h).contains("isn't a name PostgreSQL takes"));
        h.state_mut().dialogs.c = "public".into();
        // Nothing listens at that address: its failure is said, and the boxes keep what was typed.
        let e = export(&mut h);
        assert!(!e.is_empty() && !e.contains("secret"), "{e}");
        assert_eq!((h.state().dialogs.b.as_str(), h.state().session.postgis.is_none()), ("secret", true));
        // Connected, the boxes give way to the database's name, and the export starts and closes the
        // dialog; it says on landing that the database didn't answer.
        h.state_mut().session.postgis = Some("host=127.0.0.1 port=1 dbname=gis user=u".into());
        // As the desktop app runs: the export on a thread of its own.
        h.state_mut().reads_off_frame = true;
        h.run_steps(4);
        assert_eq!(h.query_all_by_label("Password").count(), 0);
        h.get_by_label("Disconnect");
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Export").click();
        h.step();
        assert_eq!(h.state().dialogs.open, None, "{:?}", h.state().dialogs.error);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while crate::exportjob::land(h.state_mut()) {
            assert!(std::time::Instant::now() < end, "the export did not end");
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: the export's thread
        }
        assert!(h.state().session.notices.iter().any(|n| n.error && n.text.contains("connect again: pg.connect")));
    }

    /// Export Table opened with no table named takes the last added; picking another renames a
    /// GeoPackage's table after it and drops a format that one can't take.
    #[test]
    fn export_table_follows_the_table_picked() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
        let mut app = RustGisApp::with_sample();
        assert!(app.run("ui.exportTable", json!({})).unwrap_err().contains("no standalone tables"));
        let plain = app.session.project.add_table(Dataset::new("plain", GeometryType::None, vec![]));
        let mut ds = Dataset::new("sites", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        ds.push(Some(Geometry::Point(rustgis_engine::geom::Coord::new(1.0, 2.0))), vec![Value::Int(1)]);
        let sites = app.session.project.add_table(ds);
        app.run("ui.exportTable", json!({})).unwrap();
        assert_eq!(app.dialogs.export_table.map(|(id, _)| id), Some(sites));
        assert_eq!((app.dialogs.mode, app.dialogs.text.as_str()), ("csv", "sites"));
        app.dialogs.mode = "shp";
        let mut h = egui_kittest::Harness::builder().with_size(vec2(900.0, 700.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        assert_eq!(h.state().dialogs.mode, "shp", "a table with geometry takes a Shapefile");
        h.get_by_label("Table").click();
        h.run_steps(4);
        // The Layers pane lists the table by this name too: the choice is the one drawn last.
        h.query_all_by_label("plain").last().unwrap().click();
        h.run_steps(4);
        let d = &h.state().dialogs;
        assert_eq!(d.export_table.map(|(id, _)| id), Some(plain));
        assert_eq!((d.mode, d.text.as_str()), ("csv", "plain"));
    }

    /// The Rename… dialog shows why a name over 200 characters isn't taken and stays open with
    /// it, the layer keeping its name; a name of 200 renames it and closes the dialog (#1817).
    #[test]
    fn the_rename_dialog_says_a_name_is_too_long() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        let id = app.session.map().layers.first().map(|l| l.id).unwrap();
        app.run("layer.select", json!({"layer": id})).unwrap();
        let old = app.session.map().layer(id).unwrap().name.clone();
        app.run("ui.dialog", json!({"name": "renameLayer"})).unwrap();
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(900.0, 700.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let ctx = ui.ctx().clone();
                super::show(app, &ctx);
            },
            app,
        );
        h.run_steps(3);
        h.state_mut().dialogs.text = "é".repeat(201);
        h.run_steps(1);
        h.get_by_label("Rename").click();
        h.run_steps(2);
        let error = h.state().dialogs.error.clone().unwrap_or_default();
        assert!(error.contains("201 characters") && error.contains("at most 200"), "{error}");
        assert_eq!(h.state().dialogs.open, Some("renameLayer"), "stays open with the reason");
        assert_eq!(h.state().session.map().layer(id).unwrap().name, old);
        h.state_mut().dialogs.text = "é".repeat(200);
        h.run_steps(1);
        h.get_by_label("Rename").click();
        h.run_steps(2);
        assert_eq!(h.state().session.map().layer(id).unwrap().name, "é".repeat(200));
        assert_eq!(h.state().dialogs.open, None);
    }

    #[test]
    fn typed_crs_reads_vn2000_provinces_and_the_map_takes_them() {
        let mut app = RustGisApp::with_sample();
        // A bare "vn2000" names no projection: it is passed on, and refused as ambiguous.
        app.dialogs.a = "vn2000".into();
        app.dialogs.text = typed_crs(&app.dialogs.a);
        assert_eq!(app.dialogs.text, "vn2000");
        let err = rustgis_engine::map::Projection::from_code(&app.dialogs.text).unwrap_err();
        assert!(err.contains("ambiguous"), "{err}");

        // Explicit "vn2000tm3" resolves to VN-2000 TM-3 preset
        app.dialogs.a = "vn2000tm3".into();
        app.dialogs.text = typed_crs(&app.dialogs.a);
        assert_eq!(app.dialogs.text, "vn2000tm3");
        let proj = rustgis_engine::map::Projection::from_code(&app.dialogs.text).unwrap();
        assert_eq!(proj.label(), "VN-2000 / TM-3 (Vietnam)");

        // Explicit "VN-2000 / UTM zone 48N" resolves to UTM 48N
        let proj_utm = rustgis_engine::map::Projection::from_code("VN-2000 / UTM zone 48N").unwrap();
        assert_eq!(proj_utm.label(), "VN-2000 / UTM zone 48N");

        // A province with the vn2000: prefix, in ASCII or Vietnamese.
        for (name, code) in [
            ("vn2000:hanoi", "vn2000tm3"),
            ("vn2000:Hà Nội", "vn2000tm3"),
            ("VN2000/Đà Nẵng", "vn2000tm3 +lon_0=107.75"),
            ("vn2000:tphcm", "vn2000tm3 +lon_0=105.75"),
            ("vn2000:vithanh", "vn2000tm3"),
            ("vn2000:vitri", "vn2000tm3"),
        ] {
            app.dialogs.a = name.into();
            app.dialogs.text = typed_crs(&app.dialogs.a);
            let proj_p = rustgis_engine::map::Projection::from_code(&app.dialogs.text).unwrap();
            assert!(proj_p.label().contains("VN-2000"), "{name}");
            assert_eq!(proj_p.code(), code, "{name}");
        }
        // A bare province name is not a coordinate system: words such as "hue" stay as typed,
        // as `map.projection` reads them.
        for name in ["hanoi", "Hà Nội", "hue", "vinh", "tphcm", "vithanh", "vitri", "vietnam"] {
            assert_eq!(typed_crs(name), name);
            assert!(rustgis_engine::map::Projection::from_code(name).is_err(), "{name}");
        }
        // A prefixed province given to the command is saved as the preset too.
        app.run("map.projection", json!({"type": "VN2000/Đà Nẵng"})).unwrap();
        assert_eq!(app.session.map().projection.code(), "vn2000tm3 +lon_0=107.75");

        // Applying VN-2000 TM-3
        app.run("map.projection", json!({"type": "vn2000tm3"})).unwrap();
        assert_eq!(app.session.map().projection.code(), "vn2000tm3");

        // Custom meridian for HCMC (105.75)
        app.run("map.projection", json!({"type": "vn2000tm3 +lon_0=105.75"})).unwrap();
        assert_eq!(app.session.map().projection.code(), "vn2000tm3 +lon_0=105.75");
    }

    #[test]
    fn ui_degree_formatting_preserves_fractions() {
        assert_eq!(format_degrees(105.0), "105°");
        assert_eq!(format_degrees(107.0), "107°");
        assert_eq!(format_degrees(105.75), "105.75°");
        assert_eq!(format_degrees(108.5), "108.5°");
        assert_eq!(format_degrees(104.25), "104.25°");
    }

    /// Add From Service's row button says Remove for a service layer already on the map, and
    /// removes it; once it is gone the row says Add again.
    #[test]
    fn a_service_layers_row_offers_to_remove_it_once_added() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        let url = "https://example.com/service/{z}/{x}/{y}.png";
        app.run("map.addTiles", json!({"url": url, "name": "Service Roads", "overlay": true})).unwrap();
        app.ui.service = Some(crate::ServiceConn {
            url: "https://example.com/service".into(),
            connection: None,
            kind: "wms",
            slot: Default::default(),
            reading: None,
            text: None,
            documents: Vec::new(),
            pending: None,
            listing: Some(json!({
                "kind": "WMS",
                "title": "Roads",
                "count": 1,
                "layers": [{
                    "name": "roads",
                    "title": "Service Roads",
                    "bbox": null,
                    "offer": {"type": "tiles", "url": url},
                }],
            })),
            added: None,
            typed: None,
            search: None,
            error: None,
            failure: None,
        });
        app.run("ui.dialog", json!({"name": "addService"})).unwrap();
        app.dialogs.mode = "wms";
        let mut h = app_harness(app);
        h.run_steps(4);
        assert!(h.query_by_label("Add").is_none(), "the layer is already on the map, so Add is not offered");
        h.get_by_label("Remove").click();
        h.run_steps(4);
        assert!(h.state().session.map().tiles.iter().all(|t| t.url != url), "Remove took the tile layer off the map");
        assert!(h.query_by_label("Add").is_some());
        assert!(h.query_by_label("Remove").is_none(), "nothing is left to remove");
    }

    /// Add Data From URL's Advanced section offers reading every page only for an address that can
    /// be paged; ticked, the layer is read as a service's, its description first (#3618).
    #[test]
    fn add_data_from_url_offers_reading_every_page_under_advanced() {
        use egui_kittest::kittest::Queryable;
        const EVERY: &str = "Read every page (up to the limit)";
        let _turn = crate::fetching::turn();
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = asked.clone();
        rustgis_engine::render::rustgis_tiles::cache::set_fetcher_with_origin(move |url, _, done, _| {
            log.lock().unwrap().push(url.to_string());
            done(Err("not served".into()));
        });
        let mut app = RustGisApp::with_sample();
        app.run("ui.addUrl", Value::Null).unwrap();
        app.dialogs.text = "https://x.org/zones.geojson".into();
        let mut h = app_harness(app);
        h.run_steps(4);
        h.get_by_label("Advanced").click();
        h.run_steps(8);
        assert!(h.query_by_label(EVERY).is_none());
        let url = "https://x.org/arcgis/rest/services/Z/FeatureServer/0/query?where=1%3D1&f=geojson";
        h.state_mut().dialogs.text = url.into();
        h.run_steps(4);
        h.get_by_label(EVERY).click();
        h.run_steps(4);
        h.get_by_label("Add").click();
        h.run_steps(4);
        let asked = asked.lock().unwrap();
        let first = asked.first().unwrap_or_else(|| panic!("nothing fetched: {:?}", h.state().dialogs.error));
        assert!(first.contains("/FeatureServer/0?") && !first.contains("/query"), "{asked:?}");
    }

    /// A geotagged JPEG's address added with Advanced's scan ticked is a raster to georeference; unticked it
    /// stays a photo, and the tick isn't sent for another address (#3682).
    #[test]
    fn add_data_from_url_can_open_a_jpeg_as_a_scan() {
        use egui_kittest::kittest::Queryable;
        const SCAN: &str = "Open as a scan (a picture with no coordinates)";
        let _turn = crate::fetching::turn();
        // A JPEG with a GPS position: one without opens as a scan with no tick (#4857).
        let pixel = rustgis_engine::data::photo::example(true, (43.467_157, "N"), (11.885_126, "E"));
        let point = br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[0,0]}}]}"#;
        rustgis_engine::render::rustgis_tiles::cache::set_fetcher_with_origin(move |url, ceiling, done, _| {
            use rustgis_engine::render::rustgis_tiles::{address::Origin, cache};
            let bytes = if url.ends_with(".jpg") { pixel.clone() } else { point.to_vec() };
            let origin = Origin::with_observed_reach(cache::split_download_limit(&url).0, ceiling).unwrap();
            done(Ok(cache::Fetched { validators: Default::default(), bytes, origin }));
        });
        // (address the box is ticked at, address added, whether it lands as a scan)
        let jpeg = "https://x.org/plan.jpg";
        for (ticked_at, added, scan) in [(Some(jpeg), jpeg, true), (None, jpeg, false), (Some(jpeg), "https://x.org/plan.geojson", false)] {
            let mut app = RustGisApp::with_sample();
            app.run("ui.addUrl", Value::Null).unwrap();
            app.dialogs.text = ticked_at.unwrap_or(added).into();
            app.dialogs.a = "Plan".into();
            let mut h = app_harness(app);
            h.run_steps(4);
            if ticked_at.is_some() {
                h.get_by_label("Advanced").click();
                h.run_steps(8);
                h.get_by_label(SCAN).click();
                h.run_steps(4);
                h.state_mut().dialogs.text = added.into();
                h.run_steps(4);
            }
            h.get_by_label("Add").click();
            h.run_steps(4);
            // The download lands in the app's logic, which this harness doesn't run.
            let ctx = h.ctx.clone();
            for _ in 0..4 {
                h.state_mut().logic(&ctx);
                h.run_steps(1);
            }
            let said: Vec<String> = h.state().session.notices.iter().map(|n| n.text.clone()).collect();
            let layer = h.state().session.map().layer_by_name("Plan");
            let georeferenced = layer
                .and_then(|l| l.raster.as_ref())
                .and_then(|r| r.preview_ok("checking georeferencing for the dialog"))
                .map(|d| d.georeferenced);
            if scan {
                assert_eq!(georeferenced, Some(false), "{added}: {said:?}");
            } else if added == jpeg {
                let is_photos = layer.is_some_and(|l| rustgis_engine::data::photo::is_photo_layer(&l.dataset));
                assert!(is_photos, "{added}: a photo with a position is a layer of photos: {said:?}");
            } else {
                // `"as": "scan"` would refuse a GeoJSON: the leftover tick isn't sent.
                assert!(layer.is_some(), "{added}: {:?} {said:?}", h.state().dialogs.error);
            }
        }
    }

    /// A service's feature layer, downloaded in the background, keeps the listed address as its
    /// source even under another name: its row offers Remove, which takes it off the map and
    /// offers Add again.
    #[test]
    fn a_service_feature_layer_is_known_once_added_by_its_address() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        let url = "https://example.com/collections/places/items";
        let id = app.session.download_started();
        assert!(app.session.download_landed(
            id,
            br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[0,0]}}]}"#.to_vec(),
        ));
        // A name of its own, so only the address it came from tells the dialog it is there.
        app.run("layer.addDownload", json!({"id": id, "url": url, "name": "Places copy", "service": true})).unwrap();
        let layer = app.session.map().layer_by_name("Places copy").unwrap().id;
        app.ui.service = Some(crate::ServiceConn {
            url: "https://example.com/collections".into(),
            connection: None,
            kind: "wfs",
            slot: Default::default(),
            reading: None,
            text: None,
            documents: Vec::new(),
            pending: None,
            listing: Some(json!({
                "kind": "WFS",
                "title": "Places",
                "count": 1,
                "layers": [{
                    "name": "places",
                    "title": "Service Places",
                    "bbox": null,
                    "offer": {"type": "features", "url": url},
                }],
            })),
            added: None,
            typed: None,
            search: None,
            error: None,
            failure: None,
        });
        app.run("ui.dialog", json!({"name": "addService"})).unwrap();
        app.dialogs.mode = "wfs";
        let mut h = app_harness(app);
        h.run_steps(4);
        assert!(h.query_by_label("Add").is_none(), "the layer is already on the map, so Add is not offered");
        h.get_by_label("Remove").click();
        h.run_steps(4);
        assert!(h.state().session.map().layer(layer).is_none(), "Remove took the feature layer off the map");
        assert!(h.query_by_label("Add").is_some());
        assert!(h.query_by_label("Remove").is_none(), "nothing is left to remove");
    }

    /// A coverage row is known by its GetCoverage request: the service's address and its own id.
    /// Its Remove takes the layer off the map and offers Add again.
    #[test]
    fn a_service_coverage_is_known_once_added_by_its_request() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run(
            "layer.addDataText",
            json!({
                "fileName": "soil.geojson",
                "name": "Soil carbon copy",
                "text": r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[0,0]}}]}"#,
            }),
        )
        .unwrap();
        let layer = app.session.map().layer_by_name("Soil carbon copy").unwrap().id;
        // What a coverage download keeps (a feature layer stands in for the raster here: the
        // dialog reads the layer's source and the GetCoverage request, not its kind).
        let wcs = "https://example.com/wcs";
        let get = "https://example.com/wcs?SERVICE=WCS&VERSION=2.0.1&REQUEST=GetCoverage&COVERAGEID=soc&FORMAT=image%2Ftiff";
        app.session.map_mut().layer_mut(layer).unwrap().dataset.source = Some(get.into());
        app.ui.service = Some(crate::ServiceConn {
            url: wcs.into(),
            connection: None,
            kind: "wcs",
            slot: Default::default(),
            reading: None,
            text: None,
            documents: Vec::new(),
            pending: None,
            listing: Some(json!({
                "kind": "WCS",
                "title": "Soils",
                "count": 1,
                "layers": [{
                    "name": "soc",
                    "title": "Soil carbon",
                    "bbox": null,
                    "offer": {
                        "type": "coverage",
                        "url": wcs,
                        "describe": "https://example.com/wcs?SERVICE=WCS&VERSION=2.0.1&REQUEST=DescribeCoverage&COVERAGEID=soc",
                        "version": "2.0.1",
                    },
                }],
            })),
            added: None,
            typed: None,
            search: None,
            error: None,
            failure: None,
        });
        app.run("ui.dialog", json!({"name": "addService"})).unwrap();
        app.dialogs.mode = "wcs";
        let mut h = app_harness(app);
        h.run_steps(4);
        assert!(h.query_by_label("Add").is_none(), "the coverage is already on the map, so Add is not offered");
        h.get_by_label("Remove").click();
        h.run_steps(4);
        assert!(h.state().session.map().layer(layer).is_none(), "Remove took the coverage off the map");
        assert!(h.query_by_label("Add").is_some());
        assert!(h.query_by_label("Remove").is_none(), "nothing is left to remove");
    }

    /// A grouped OGC API collection imported with Import All says it is on the map; its row has no
    /// Add or Remove (the group's child is removed in the Layers pane).
    #[test]
    fn an_imported_collection_says_it_is_on_the_map() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        let url = "https://example.com/collections/places/items";
        app.run(
            "layer.addDataText",
            json!({
                "fileName": "places.geojson",
                "name": "Places copy",
                "text": r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[0,0]}}]}"#,
            }),
        )
        .unwrap();
        let layer = app.session.map().layer_by_name("Places copy").unwrap().id;
        // What `service.import` gives each collection's child.
        app.session.map_mut().layer_mut(layer).unwrap().dataset.source = Some(url.into());
        app.ui.service = Some(crate::ServiceConn {
            url: "https://example.com/collections".into(),
            connection: None,
            kind: "ogcapi",
            slot: Default::default(),
            reading: None,
            text: None,
            documents: Vec::new(),
            pending: None,
            listing: Some(json!({
                "kind": "OGC API Features",
                "title": "Places",
                "count": 1,
                "layers": [{
                    "name": "places",
                    "title": "Service Places",
                    "bbox": null,
                    "offer": {"type": "features", "url": url},
                }],
            })),
            added: None,
            typed: None,
            search: None,
            error: None,
            failure: None,
        });
        app.run("ui.dialog", json!({"name": "addService"})).unwrap();
        app.dialogs.mode = "ogcapi";
        let mut h = app_harness(app);
        h.run_steps(4);
        assert!(h.query_by_label("On the map").is_some(), "the collection is in the imported group");
        assert!(h.query_by_label("Add").is_none(), "grouped features have no individual Add");
        assert!(h.query_by_label("Remove").is_none(), "grouped features are removed in the Layers pane");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn coordinate_surface_read_keeps_input_until_actual_completion() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::raster::{ColorHint, Crs, FileRevision, GeoTransform, Raster, cogwrite};
        let file = tempfile::Builder::new().suffix(".tif").tempfile().unwrap();
        let mut raster = Raster::new(
            "DEM",
            1,
            1,
            vec![vec![7144.75]],
            GeoTransform { origin_x: 10., origin_y: 46., pixel_width: 1., pixel_height: -1. },
            Crs::LonLat,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        std::fs::write(file.path(), cogwrite::write(&raster, 0).unwrap()).unwrap();
        raster.set_embedded_source_revision(FileRevision::of(file.path()).unwrap());
        for outcome in ["success", "constraint", "cancel"] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            app.run("layer.template", json!({"template":"points","name":"Survey"})).unwrap();
            let target = app.session.active_layer.unwrap();
            app.run("layer.template", json!({"template":"points","name":"Other"})).unwrap();
            let other = app.session.active_layer.unwrap();
            app.session.active_layer = Some(target);
            if outcome == "constraint" {
                app.run("data.attributeRule", json!({"layer":target,"name":"refuse","kind":"constraint","expression":"1 = 0"})).unwrap();
            }
            let mut layer = rustgis_engine::map::raster::RasterLayer::from_path(raster.clone(), file.path().display().to_string());
            layer.in_place = true;
            app.session.map_mut().add_raster("DEM", layer);
            app.run("edit.elevation", json!({"mode":"surface","surface":"DEM"})).unwrap();
            app.run("edit.enable", json!({"on":true})).unwrap();
            app.run("ui.dialog", json!({"name":"createPointXY"})).unwrap();
            app.dialogs.a = "10.2".into();
            app.dialogs.b = "45.8".into();
            app.dialogs.text = "retained name".into();
            app.reads_off_frame = true;
            let mut h = egui_kittest::Harness::builder().allow_missing_glyphs().with_size(vec2(900., 600.)).build_ui_state(
                |ui, state: &mut (RustGisApp, bool)| {
                    if state.1 {
                        state.0.logic(ui.ctx());
                        state.0.ui(ui);
                    } else {
                        create_point_xy(&mut state.0, ui);
                        crate::readjob::status(&state.0, ui, &Tokens::get(ui.ctx()));
                    }
                },
                (app, false),
            );
            h.get_by_label("Add Point").click();
            h.run_steps(1);
            assert_eq!(h.state().0.dialogs.a, "10.2", "a queued receipt must retain X");
            assert_eq!(h.state().0.dialogs.b, "45.8");
            assert_eq!(h.state().0.dialogs.text, "retained name");
            h.state_mut().0.session.active_layer = Some(other);
            h.run_steps(1);
            assert!(h.query_by_label("Add to: Survey").is_some(), "a pending form keeps its admitted destination");
            h.run_steps(2); // Settle the pending label/status layout before locating Cancel.
            if outcome == "cancel" {
                h.get_by_label("Cancel").click();
                h.run_steps(1);
            }
            h.state_mut().1 = true;
            let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while h.state().0.background_busy() {
                assert!(std::time::Instant::now() < end);
                h.run_steps(1);
                std::thread::yield_now();
            }
            h.run_steps(1);
            assert!(h.query_by_label("Add to: Other").is_some(), "a completed form follows selection again");
            assert!(h.state().0.session.map().layer(other).unwrap().dataset.features.is_empty());
            if outcome == "success" {
                assert!(h.state().0.dialogs.a.is_empty());
                assert!(h.state().0.dialogs.b.is_empty());
                assert!(h.state().0.dialogs.text.is_empty());
                assert_eq!(h.state().0.session.map().layer(target).unwrap().dataset.features.len(), 1);
            } else {
                assert_eq!(h.state().0.dialogs.a, "10.2", "{outcome}: {:?}", h.state().0.session.notices);
                assert_eq!(h.state().0.dialogs.b, "45.8");
                assert_eq!(h.state().0.dialogs.text, "retained name");
                assert!(h.state().0.session.map().layer(target).unwrap().dataset.features.is_empty());
            }
        }
    }

    /// Drive the full app, including the shortcuts that own Escape and the dialog's Enter.
    #[test]
    fn coordinate_point_form_repeats_and_retains_invalid_input() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("project.new", json!({})).unwrap();
        app.run("edit.enable", json!({"on":true})).unwrap();
        app.run("layer.template", json!({"template":"points", "name":"Read in place"})).unwrap();
        let streamed = app.session.active_layer.unwrap();
        app.session.map_mut().layer_mut(streamed).unwrap().dataset.windowed = true;
        app.run("ui.dialog", json!({"name":"createPointXY"})).unwrap();
        app.dialogs.a = "14.3".into();
        app.dialogs.b = "-41.2".into();
        app.dialogs.text = "Survey".into();
        app.ws.recording = Some(Vec::new());
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        h.get_by_role_and_label(Role::Button, "Add Point").click();
        h.run_steps(4);
        assert_eq!(h.state().dialogs.open, Some("createPointXY"));
        assert_eq!(h.state().dialogs.a, "");
        assert_eq!(h.state().dialogs.b, "");
        assert_eq!(h.state().dialogs.text, "");
        let point_layer = h.state().session.active_layer.unwrap();
        assert_eq!(h.state().session.map().layers.len(), 2);
        assert_eq!(h.state().session.map().layer(point_layer).unwrap().dataset.features.len(), 1);
        assert!(
            h.state().ws.recording.as_ref().unwrap().last().unwrap().params.get("layer").is_none(),
            "fallback records no incompatible target"
        );
        h.event(egui::Event::Text("bad".into()));
        h.run_steps(3);
        assert_eq!(h.state().dialogs.a, "bad", "successful fallback keeps typing in X after the streamed-layer hint disappears");
        h.state_mut().dialogs.b = "0".into();
        h.key_press(egui::Key::Enter);
        h.run_steps(4);
        assert!(h.state().dialogs.error.is_some());
        assert_eq!(h.state().dialogs.a, "bad");
        assert_eq!(h.state().session.map().layer(point_layer).unwrap().dataset.features.len(), 1);
        h.state_mut().dialogs.a = "15".into();
        h.key_press(egui::Key::Enter);
        h.run_steps(4);
        assert!(h.state().dialogs.error.is_none());
        assert_eq!(h.state().session.map().layers.len(), 2);
        assert_eq!(h.state().session.map().layer(point_layer).unwrap().dataset.features.len(), 2);
        assert_eq!(
            h.state().ws.recording.as_ref().unwrap().last().unwrap().params["layer"],
            "Points",
            "later points record their actual target"
        );
        h.state_mut().run("tool.set", json!({"tool":"measure"})).unwrap();
        h.run_steps(3);
        // Above the toasts in the map's corner.
        let at = h.state().map.view_rect.unwrap().0.right_center() - vec2(80.0, 0.0);
        h.event(egui::Event::PointerMoved(at));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
        }
        h.run_steps(3);
        assert_eq!(h.state().map.sketch_len(), 1);
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        assert_eq!(h.state().map.sketch_len(), 0);
        assert_eq!(h.state().dialogs.open, Some("createPointXY"));
        let shapes = h.state_mut().session.map_mut().add_dataset(rustgis_engine::data::Dataset::new(
            "Shapes",
            rustgis_engine::data::GeometryType::Polygon,
            vec![],
        ));
        h.state_mut().session.active_layer = Some(shapes);
        for circle in [true, false] {
            h.state_mut().run("tool.set", json!({"tool":if circle {"circle"} else {"rotatedBox"}})).unwrap();
            h.run_steps(3);
            let view = h.state().map.view_rect.unwrap().0;
            let start = view.right_bottom() - vec2(120.0, 120.0);
            if circle {
                assert!(crate::circleedit::drag_start(h.state_mut(), view, start, true));
                crate::circleedit::drag_to(h.state_mut(), view, start + vec2(40.0, 40.0));
            } else {
                assert!(crate::boxedit::drag_start(h.state_mut(), view, start, true));
                crate::boxedit::drag_to(h.state_mut(), view, start + vec2(40.0, 40.0), false);
            }
            h.key_press(egui::Key::Escape);
            h.run_steps(3);
            assert!(
                !crate::circleedit::drawing(h.state()) && !crate::boxedit::drawing(h.state()),
                "Escape cancels the active shape gesture"
            );
            assert_eq!(h.state().dialogs.open, Some("createPointXY"));
            crate::circleedit::drag_stop(h.state_mut());
            crate::boxedit::drag_stop(h.state_mut());
            assert!(h.state().session.map().layer(shapes).unwrap().dataset.features.is_empty());
        }
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        assert_eq!(h.state().dialogs.open, None);
    }

    #[test]
    fn whole_number_and_max_zoom_parsers() {
        assert_eq!(parse_whole_number("1,000"), Ok(1000));
        assert_eq!(parse_whole_number("1000"), Ok(1000));
        assert!(parse_whole_number("1.5").is_err());
        assert!(parse_whole_number("1,2").is_err());

        assert_eq!(parse_number_field("", "Maximum zoom"), Ok(None));
        assert_eq!(parse_number_field("   ", "Maximum zoom"), Ok(None));
        assert_eq!(parse_number_field("18", "Maximum zoom"), Ok(Some(18.0)));
        assert!(parse_number_field("abc", "Maximum zoom").is_err());
        assert!(parse_number_field("NaN", "Maximum zoom").is_err());
        assert!(parse_number_field("inf", "Maximum zoom").is_err());
    }

    #[test]
    fn extracting_tiles_does_not_follow_the_index_into_a_replacement_layer() {
        let mut app = RustGisApp::with_sample();
        app.run("project.new", json!({})).unwrap();
        let tile = json!({"id":"atlas","name":"Atlas","url":"https://tiles.invalid/world.pmtiles","visible":false});
        app.run("map.addTiles", tile.clone()).unwrap();
        app.run("ui.dialog", json!({"name":"extractTiles","index":0})).unwrap();
        app.run("map.removeTiles", json!({"name":"Atlas"})).unwrap();
        app.run("map.addTiles", tile).unwrap();
        let mut h = app_harness(app);
        h.run_steps(3);
        assert!(h.state().dialogs.open.is_none());
        assert!(h.state().session.notices.iter().any(|n| n.error && n.text.contains("PMTiles layer changed")));
    }

    /// `add_for_editing` rejects decimal row limits like `"1.5"`, and Add Tile Layer rejects
    /// non-numeric / non-finite Maximum zoom inputs instead of silently ignoring them.
    #[test]
    fn add_for_editing_and_add_tiles_reject_invalid_numbers() {
        use egui_kittest::kittest::Queryable;

        let mut app = RustGisApp::with_sample();
        app.dialogs.c = "roads".into();
        app.dialogs.e = "1.5".into();
        let err = add_for_editing(&mut app, "postgres://localhost/db".into()).unwrap_err();
        assert!(err.contains("whole number"), "expected whole-number error for 1.5, got: {err}");

        for bad_zoom in ["abc", "NaN"] {
            let mut app = RustGisApp::with_sample();
            app.run("project.new", json!({})).unwrap();
            app.run("ui.dialog", json!({"name": "addTiles"})).unwrap();
            app.dialogs.text = "https://example.com/{z}/{x}/{y}.png".into();
            app.dialogs.c = bad_zoom.into();
            let mut h = app_harness(app);
            h.run_steps(3);
            h.get_by_label("Add").click();
            h.run_steps(3);
            assert!(
                h.state().dialogs.error.as_deref().is_some_and(|e| e.contains("Maximum zoom must be a number")),
                "{bad_zoom}: expected validation error, got {:?}",
                h.state().dialogs.error
            );
            assert!(h.state().session.map().tiles.is_empty(), "{bad_zoom}: invalid maxZoom must not add tiles");
        }
    }

    #[test]
    fn protomaps_basemap_is_an_editable_style_and_never_leaks_to_an_overlay() {
        use egui_kittest::kittest::Queryable;
        for overlay in [false, true] {
            let mut app = RustGisApp::with_sample();
            app.run("project.new", json!({})).unwrap();
            app.run("ui.dialog", json!({"name":"addTiles"})).unwrap();
            app.dialogs.text = "https://example.org/world.pmtiles".into();
            let mut h = app_harness(app);
            h.run_steps(3);
            h.get_by_label("Protomaps basemap").click();
            h.run_steps(3);
            h.get_by_label("Dark").click();
            h.run_steps(3);
            h.state_mut().dialogs.flag = overlay;
            h.run_steps(3);
            h.get_by_label("Add").click();
            h.run_steps(3);
            let layer = &h.state().session.map().tiles[0];
            assert_eq!(layer.overlay, overlay);
            assert_eq!(layer.style_layers.contains("#283542"), !overlay);
        }
    }

    /// Add Tile Layer's Minimum zoom reaches the layer, and one that isn't a number is said (#4088).
    #[test]
    fn add_tiles_takes_a_minimum_zoom() {
        use egui_kittest::kittest::Queryable;

        // Typed, a value that isn't a zoom level is refused (map.addTiles would fit it).
        const FROM_0_TO_24: &str = "Minimum zoom is a whole number from 0 to 24";
        for (min, error) in
            [("12", None), ("twelve", Some("Minimum zoom must be a number")), ("12.5", Some(FROM_0_TO_24)), ("25", Some(FROM_0_TO_24))]
        {
            let mut app = RustGisApp::with_sample();
            app.run("project.new", json!({})).unwrap();
            app.run("ui.dialog", json!({"name": "addTiles"})).unwrap();
            app.dialogs.text = "https://example.com/{z}/{x}/{y}.png".into();
            app.dialogs.d = min.into();
            app.dialogs.c = "16".into();
            let mut h = app_harness(app);
            h.run_steps(3);
            h.get_by_label("Add").click();
            h.run_steps(3);
            let ranges: Vec<_> = h.state().session.map().tiles.iter().map(|t| (t.min_zoom, t.max_zoom)).collect();
            match error {
                None => assert_eq!(ranges, [(12, 16)]),
                Some(expected) => {
                    assert!(ranges.is_empty(), "{min}: {ranges:?}");
                    let shown = h.state().dialogs.error.clone().unwrap_or_default();
                    assert!(shown.contains(expected), "{min}: {shown}");
                }
            }
        }
    }

    fn move_token_dialog(which: &str, url: &str) -> egui_kittest::Harness<'static, RustGisApp> {
        move_token_dialog_at(which, url, "move-ui757.example")
    }

    fn move_token_dialog_at(which: &str, url: &str, host: &str) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        let scheme = if url.starts_with("http://") { "http" } else { "https" };
        for (name, path) in [("First", "/one"), ("Second", "/two"), ("Other port", ":444/other")] {
            let address = format!("{scheme}://{host}{path}");
            app.run("connection.new", json!({"kind":"wms","name":name,"address":address})).unwrap();
        }
        app.run(
            "connection.new",
            json!({"kind":"wms","name":"Already configured","address":format!("https://{host}/three"),"auth":"query","keyName":"key"}),
        )
        .unwrap();
        app.run("ui.dialog", json!({"name":which})).unwrap();
        app.dialogs.text = url.into();
        let mut h = app_harness(app);
        h.run_steps(3);
        h
    }

    fn type_move_address(which: &str, url: &str) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut h = move_token_dialog(which, "");
        let id = crate::move_token::address_id(h.state());
        h.ctx.memory_mut(|m| m.request_focus(id));
        h.run_steps(2);
        h.event(egui::Event::Text(url.into()));
        h.run_steps(4);
        assert_eq!(h.state().dialogs.text, url);
        h
    }

    fn undo_address(h: &mut egui_kittest::Harness<'static, RustGisApp>, expected: &str) {
        let id = crate::move_token::address_id(h.state());
        h.ctx.memory_mut(|m| m.request_focus(id));
        h.run_steps(2);
        assert!(h.ctx.memory(|m| m.has_focus(id)));
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
        h.run_steps(2);
        assert_eq!(h.state().dialogs.text, expected);
    }

    /// An address typed and dropped isn't brought back by Undo when its form is opened again
    /// (#6240): cancelled, or opened anew before a frame showed it closed. While the form stays
    /// open, after an add that was refused too, Undo works.
    #[test]
    fn an_address_dropped_with_its_form_is_not_undone_into_the_next() {
        use egui_kittest::kittest::Queryable;
        let url = "https://move-ui757.example/a?token=RGSYNTH_dropped6240";
        for which in ["addUrl", "addTiles", "addService"] {
            for cancelled in [true, false] {
                let mut h = type_move_address(which, url);
                if cancelled {
                    // Add From Service has no Cancel button: closed as Escape asks.
                    if which == "addService" {
                        h.state_mut().dialogs.cancel = Some(which);
                    } else {
                        h.get_by_label("Cancel").click();
                    }
                    h.run_steps(3);
                    assert!(h.state().dialogs.open.is_none(), "{which}");
                }
                h.state_mut().run("ui.dialog", json!({"name": which})).unwrap();
                h.run_steps(3);
                undo_address(&mut h, "");
            }
            // Closed and opened again between two frames, as a download that failed does.
            let mut h = type_move_address(which, url);
            let d = &mut h.state_mut().dialogs;
            d.opened = d.opened.wrapping_add(1);
            d.text.clear();
            h.run_steps(3);
            undo_address(&mut h, "");
            // Another dialog in its place: forgotten then, not only as the form is next opened.
            let mut h = type_move_address(which, url);
            let id = crate::move_token::address_id(h.state());
            let can_undo = |h: &egui_kittest::Harness<'static, RustGisApp>| {
                let state = egui::text_edit::TextEditState::load(&h.ctx, id).unwrap();
                state.undoer().has_undo(&(state.cursor.char_range().unwrap_or_default(), String::new()))
            };
            assert!(can_undo(&h), "{which}");
            h.state_mut().run("ui.dialog", json!({"name": "bookmark"})).unwrap();
            h.run_steps(3);
            assert!(!can_undo(&h), "{which}");
            let mut h = type_move_address(which, url);
            h.state_mut().dialogs.error = Some("refused".into());
            h.run_steps(3);
            undo_address(&mut h, "");
            let id = crate::move_token::address_id(h.state());
            assert!(h.ctx.memory(|m| m.has_focus(id)));
            h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z);
            h.run_steps(2);
            assert_eq!(h.state().dialogs.text, url, "{which}: its history is kept");
        }
    }

    fn choose_move(h: &mut egui_kittest::Harness<'static, RustGisApp>) {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        h.get_by_label("Move token to a saved connection").click();
        h.run_steps(3);
        let combo = h.get_by_role_and_label(Role::ComboBox, "Connection");
        assert_eq!(combo.value().as_deref(), Some("Choose a connection…"));
        combo.click();
        h.run_steps(3);
        assert!(h.query_by_label("Other port").is_none());
        assert!(h.query_by_label("Already configured").is_none());
        h.get_by_role_and_label(Role::Button, "Second").click();
        h.run_steps(3);
    }

    #[test]
    fn move_token_cancel_edit_and_decline_leave_connections_unchanged() {
        use egui_kittest::kittest::Queryable;
        let url = "https://move-ui757.example/{z}/{x}/{y}.png?api_key=RGSYNTH_decline";
        let mut h = move_token_dialog("addTiles", url);
        let before = h.state().session.connections.clone();
        choose_move(&mut h);
        assert!(h.query_by_label("Remember on this computer").is_none());
        h.get_by_label("Cancel").click();
        h.run_steps(3);
        assert!(h.state().dialogs.open.is_none());
        assert!(h.state().session.map().tiles.is_empty());
        assert_eq!(h.state().session.connections, before);

        let mut h = move_token_dialog("addUrl", "https://move-ui757.example/roads.geojson?token=RGSYNTH_edit");
        choose_move(&mut h);
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Address").click();
        h.run_steps(2);
        h.event(egui::Event::Text("x".into()));
        h.run_steps(2);
        assert!(h.query_by_label("Move and Add").is_none());
        assert_eq!(h.state().session.connections, before);

        let mut h = move_token_dialog("addTiles", url);
        h.state_mut().run("connection.remove", json!({"id":"Already configured"})).unwrap();
        h.run_steps(3);
        let before = h.state().session.connections.clone();
        h.get_by_label("Add").click();
        h.run_steps(3);
        let tile = &h.state().session.map().tiles[0];
        assert_eq!(tile.url, url);
        assert!(tile.connection.is_empty());
        assert_eq!(h.state().session.connections, before);
        assert!(!h.state_mut().session.project.saved_text(None).unwrap().0.contains("RGSYNTH_decline"));
    }

    #[test]
    fn move_token_accepts_a_tile_host_label_only_when_the_rest_of_the_address_is_clean() {
        use egui_kittest::kittest::Queryable;
        let mut h = move_token_dialog_at("addTiles", "", "tiles.example");
        for url in [
            "https://tiles.example/pretilespost/{z}/{x}/{y}.png?key=tiles",
            "https://tiles.example/pre%74ilespost/{z}/{x}/{y}.png?key=tiles",
            "https://tiles.example/{z}/{x}/{y}.png?key=tiles&style=pretilespost",
            "https://tiles.example/{z}/{x}/{y}.png?style=pret%69lespost&key=tiles",
            "https://tiles@tiles.example/{z}/{x}/{y}.png?key=tiles",
            "https://tiles.example:bad/{z}/{x}/{y}.png?key=tiles",
        ] {
            h.state_mut().dialogs.text = url.into();
            h.run_steps(3);
            assert!(h.query_by_label("Move token to a saved connection").is_none());
        }
        let clean = "https://tiles.example/{z}/{x}/{y}.png";
        h.state_mut().dialogs.text = format!("{clean}?key=tiles");
        h.run_steps(3);
        choose_move(&mut h);
        h.get_by_label("Move and Add").click();
        h.run_steps(3);
        let app = h.state();
        assert!(app.dialogs.open.is_none());
        let tile = &app.session.map().tiles[0];
        assert_eq!(tile.connection, app.session.connections.find("Second").unwrap().id);
        assert_eq!(rustgis_engine::data::login_address::inner(&tile.url), clean);
    }

    #[test]
    fn move_token_adds_tiles_only_after_an_explicit_choice_and_records_only_the_clean_address() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::render::rustgis_tiles::logins;
        let url = "https://move-ui757.example/{z}/{x}/{y}.png?style=light&api_key=RGSYNTH_tiles757";
        let mut h = type_move_address("addTiles", url);
        let app = h.state_mut();
        app.session.database_logins.set_store(Some(std::sync::Arc::new(rustgis_engine::data::secrets::MemorySecrets::new())));
        app.ws.recording = Some(Vec::new());
        h.get_by_label("Move token to a saved connection").click();
        h.run_steps(3);
        h.get_by_label("Move and Add").click();
        h.run_steps(3);
        assert!(h.state().session.map().tiles.is_empty());
        assert!(h.state().dialogs.error.is_some());
        h.get_by_label("Move token to a saved connection").click();
        h.run_steps(3);
        choose_move(&mut h);
        h.get_by_label("Remember on this computer").click();
        h.run_steps(2);
        h.get_by_label("Move and Add").click();
        h.run_steps(3);
        let app = h.state();
        assert!(app.dialogs.open.is_none(), "{:?}", app.dialogs.error);
        let picked = app.session.connections.find("Second").unwrap();
        assert!(picked.remembered);
        assert!(app.session.connections.find("First").unwrap().auth.is_empty());
        let tile = &app.session.map().tiles[0];
        assert_eq!(tile.connection, picked.id);
        assert_eq!(logins::apply(&tile.url).unwrap().unwrap().url, url);
        assert!(!tile.url.contains("RGSYNTH"));
        let steps = app.ws.recording.as_ref().unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].params["url"], "https://move-ui757.example/{z}/{x}/{y}.png?style=light");
        assert_eq!(steps[0].params["connection"], picked.id);
        assert!(!app.session.sources.to_json().contains("RGSYNTH"));
        h.state_mut().run("ui.dialog", json!({"name":"addTiles"})).unwrap();
        h.run_steps(3);
        undo_address(&mut h, "");
    }

    #[test]
    fn move_token_can_also_supply_an_unassigned_layer_at_the_same_origin() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::render::rustgis_tiles::logins;

        let first = "https://move-ui757.example/a/{z}/{x}/{y}.png?token=RGSYNTH_first757";
        let mut h = move_token_dialog("addTiles", first);
        h.state_mut().run("connection.remove", json!({"id":"Already configured"})).unwrap();
        h.run_steps(3);
        h.get_by_label("Add").click();
        h.run_steps(3);
        assert!(h.state().session.map().tiles[0].connection.is_empty());
        assert_eq!(h.state().session.map().tiles[0].url, first);

        let app = h.state_mut();
        app.run("ui.dialog", json!({"name":"addTiles"})).unwrap();
        app.dialogs.text = "https://move-ui757.example/b/{z}/{x}/{y}.png?token=RGSYNTH_second757".into();
        h.run_steps(3);
        choose_move(&mut h);
        h.get_by_label("Move and Add").click();
        h.run_steps(3);
        let s = &h.state().session;
        let old = s.map().tiles.iter().find(|t| logins::inner(&t.url).contains("/a/")).unwrap();
        assert_eq!(old.connection, s.connections.find("Second").unwrap().id);
        assert_eq!(logins::apply(&old.url).unwrap().unwrap().url, first.replace("first757", "second757"));
    }

    #[test]
    fn move_token_retries_a_failed_add_without_logging_in_again() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::render::rustgis_tiles::logins;

        let url = "https://move-ui757.example/{z}/{x}/{y}.png?token=RGSYNTH_retry757";
        let mut h = type_move_address("addTiles", url);
        h.state_mut().dialogs.d = "10".into();
        h.state_mut().dialogs.c = "5".into();
        choose_move(&mut h);
        h.get_by_label("Move and Add").click();
        h.run_steps(3);
        let app = h.state();
        assert!(app.dialogs.error.is_some());
        assert!(app.session.map().tiles.is_empty());
        assert_eq!(app.dialogs.text, "https://move-ui757.example/{z}/{x}/{y}.png");
        let generation = app.session.connections.generation;
        undo_address(&mut h, "https://move-ui757.example/{z}/{x}/{y}.png");
        h.state_mut().dialogs.c = "12".into();
        h.get_by_label("Add").click();
        h.run_steps(3);
        let s = &h.state().session;
        assert_eq!(s.connections.generation, generation);
        let tile = &s.map().tiles[0];
        assert_eq!(tile.connection, s.connections.find("Second").unwrap().id);
        assert_eq!(logins::apply(&tile.url).unwrap().unwrap().url, url);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn move_token_file_pick_drops_the_web_login_and_pending_consent() {
        let url = "https://move-ui757.example/{z}/{x}/{y}.png?token=RGSYNTH_local757";
        for (mode, file) in [("style", "style.json"), ("pmtiles", "city.pmtiles"), ("mbtiles", "city.mbtiles")] {
            let mut h = move_token_dialog("addTiles", url);
            choose_move(&mut h);
            let ctx = h.ctx.clone();
            let app = h.state_mut();
            crate::move_token::prepare(app, &ctx, &mut json!({"url":url})).unwrap();
            set_tile_file(app, mode, file.into());
            let mut params = json!({"url":app.dialogs.text});
            crate::move_token::prepare(app, &ctx, &mut params).unwrap();
            assert_eq!(params, json!({"url":file}));

            let mut h = move_token_dialog("addTiles", url);
            choose_move(&mut h);
            let ctx = h.ctx.clone();
            let app = h.state_mut();
            set_tile_file(app, mode, file.into());
            let mut params = json!({"url":app.dialogs.text});
            crate::move_token::prepare(app, &ctx, &mut params).unwrap();
            assert!(app.session.connections.find("Second").unwrap().auth.is_empty());
        }
    }

    #[test]
    fn move_token_binds_the_download_and_service_listing_without_the_pasted_value() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::render::rustgis_tiles::logins;
        let _turn = crate::fetching::turn();
        cache::set_fetcher(|_, done| done(Ok(br#"{"type":"FeatureCollection","features":[]}"#.to_vec())));
        for (which, path, submit) in [("addUrl", "roads.geojson", "Move and Add"), ("addService", "wms", "Move and Connect")] {
            let url = format!("https://move-ui757.example/{path}?access_token=RGSYNTH_download757");
            let mut h = type_move_address(which, &url);
            choose_move(&mut h);
            h.get_by_label(submit).click();
            h.run_steps(3);
            let app = h.state();
            let id = &app.session.connections.find("Second").unwrap().id;
            let address = if which == "addUrl" {
                let p = &app.ui.downloads.first().unwrap().params;
                assert_eq!(p["connection"], *id);
                p["url"].as_str().unwrap()
            } else {
                let source = app.ui.service.as_ref().unwrap();
                assert_eq!(source.connection.as_ref(), Some(id));
                assert_eq!(app.dialogs.text, "https://move-ui757.example/wms");
                &source.url
            };
            assert!(!address.contains("RGSYNTH"));
            assert_eq!(logins::apply(address).unwrap().unwrap().url, url);
            if which == "addUrl" {
                h.state_mut().run("ui.dialog", json!({"name":which})).unwrap();
                h.run_steps(3);
                undo_address(&mut h, "");
            } else {
                undo_address(&mut h, "https://move-ui757.example/wms");
            }
        }
    }

    #[test]
    fn move_token_deferred_failure_restores_only_its_own_clean_form() {
        use egui_kittest::kittest::Queryable;
        let _turn = crate::fetching::turn();
        cache::set_fetcher(|_, done| done(Err("offline".into())));
        let clean = "https://move-ui757.example/retry.geojson?style=light";
        for later in [false, true] {
            let mut h = move_token_dialog("addUrl", &format!("{clean}&token=RGSYNTH_deferred757"));
            h.state_mut().dialogs.a = "Roads".into();
            choose_move(&mut h);
            h.get_by_label("Move and Add").click();
            h.run_steps(3);
            let app = h.state_mut();
            assert!(app.dialogs.open.is_none());
            let chosen = app.session.connections.find("Second").unwrap().id.clone();
            if later {
                app.run("ui.dialog", json!({"name":"addUrl"})).unwrap();
                app.dialogs.text = "https://elsewhere.example/new.geojson".into();
            }
            app.poll_data_downloads();
            assert!(app.ui.downloads.is_empty());
            assert_eq!(app.dialogs.open, Some("addUrl"));
            if later {
                assert_eq!(app.dialogs.text, "https://elsewhere.example/new.geojson");
                assert!(app.dialogs.connection.is_none());
                assert!(app.dialogs.error.is_none());
            } else {
                assert_eq!(app.dialogs.text, clean);
                assert_eq!(app.dialogs.a, "Roads");
                assert_eq!(app.dialogs.connection.as_ref(), Some(&chosen));
                assert!(!app.dialogs.error.as_ref().unwrap().contains("RGSYNTH"));
                h.run_steps(3);
                h.get_by_label("Add").click();
                h.run_steps(3);
                let params = &h.state().ui.downloads[0].params;
                assert_eq!(params["connection"], chosen);
                assert_eq!(params["name"], "Roads");
                assert!(!params.to_string().contains("RGSYNTH"));
            }
        }
    }

    /// The datasets a command names of a package go on to its read (#5086), and to no other file's.
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    #[test]
    fn a_package_s_chosen_layers_go_with_its_download() {
        let layers = json!(["p30/a.geojson", "p30/b.geojson"]);
        for (file, kept) in [("Chile.ppkx", Some(&layers)), ("towns.geojson", None)] {
            let _turn = crate::fetching::turn();
            cache::set_fetcher(|_, _| {});
            let mut app = RustGisApp::with_sample();
            app.run("ui.addUrl", json!({"url": format!("https://layers5086.example/{file}"), "layers": layers})).unwrap();
            assert_eq!(app.ui.downloads.len(), 1, "{file}");
            assert_eq!(app.ui.downloads[0].params.get("layers"), kept, "{file}");
        }
    }

    /// A package whose token moves to a login (#5086): the folder asked for is used though the
    /// login binds another address to it, and a download that fails brings the form back,
    /// unless another dialog was opened meanwhile.
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    #[test]
    fn a_package_with_a_login_keeps_its_folder_and_its_form() {
        use egui_kittest::kittest::Queryable;
        if std::env::var_os(rustgis_engine::data::dirs::PACKAGES_ENV).is_some_and(|v| !v.is_empty()) {
            return;
        }
        let _turn = crate::fetching::turn();
        for replaced in [false, true] {
            cache::set_fetcher(|_, done| done(Err("offline".into())));
            let clean = "https://move-ui757.example/Chile.ppkx";
            let mut h = move_token_dialog("addUrl", &format!("{clean}?token=RGSYNTH_package5086"));
            let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let log = asked.clone();
            let app = h.state_mut();
            app.ui.ask_packages_folder = true;
            app.services.path_picker = true;
            app.services.open_async = Some(Box::new(move |purpose| log.lock().unwrap().push(purpose.to_string())));
            choose_move(&mut h);
            h.get_by_label("Move and Add").click();
            h.run_steps(3);
            let app = h.state_mut();
            assert!(app.dialogs.open.is_none() && app.ui.downloads.is_empty(), "nothing is fetched before the answer");
            let purpose = asked.lock().unwrap().last().cloned().expect("a folder was asked for");
            if replaced {
                app.run("ui.dialog", json!({"name": "addUrl"})).unwrap();
                app.dialogs.open = None;
            }
            let chosen = std::env::temp_dir().join("rustgis-chosen-5086");
            assert!(app.answer_path_then(&purpose, std::slice::from_ref(&chosen)));
            assert_eq!(app.ui.downloads.len(), 1);
            let id = app.ui.downloads[0].id;
            assert_eq!(app.ui.package_folders, [(id, chosen)]);
            app.poll_data_downloads();
            if replaced {
                assert!(app.dialogs.open.is_none() && app.dialogs.url_retry.is_none(), "the form replaced doesn't come back");
                continue;
            }
            assert_eq!(app.dialogs.open, Some("addUrl"));
            assert_eq!(app.dialogs.text, clean);
            assert!(!app.dialogs.error.as_ref().unwrap().contains("RGSYNTH"));
        }
    }

    #[test]
    fn move_token_follows_the_probe_to_its_download_and_respects_cancellation() {
        use egui_kittest::kittest::Queryable;
        let _turn = crate::fetching::turn();
        cache::set_fetcher(|_, done| done(Err("offline".into())));
        let clean = "https://move-ui757.example/roads.tif";
        for cancel in [false, true] {
            let mut h = move_token_dialog("addUrl", &format!("{clean}?token=RGSYNTH_probe757"));
            choose_move(&mut h);
            h.get_by_label("Move and Add").click();
            h.run_steps(3);
            let app = h.state_mut();
            assert!(app.dialogs.open.is_none());
            let probe = &app.ui.cog_probes[0].2;
            *probe.lock().unwrap() = Some(Ok(false));
            // Delay the transfer's answer until after the probe has been consumed.
            let callbacks = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let hold = callbacks.clone();
            cache::set_fetcher(move |_, done| hold.lock().unwrap().push(done));
            app.poll_data_downloads();
            let id = app.ui.downloads[0].id;
            if cancel {
                app.cancel_download(id);
            }
            let done = callbacks.lock().unwrap().pop().unwrap();
            done(Err("offline".into()));
            cache::set_fetcher(|_, done| done(Err("offline".into())));
            app.poll_data_downloads();
            if cancel {
                assert!(app.dialogs.open.is_none());
                assert!(app.dialogs.url_retry.is_none());
            } else {
                assert_eq!(app.dialogs.open, Some("addUrl"));
                assert_eq!(app.dialogs.text, clean);
                assert_eq!(app.dialogs.connection.as_ref(), Some(&app.session.connections.find("Second").unwrap().id));
            }
        }
    }

    #[test]
    fn move_token_is_not_offered_for_public_signed_or_unmatched_addresses() {
        use egui_kittest::kittest::Queryable;
        for url in [
            "https://move-ui757.example/a.geojson",
            "https://move-ui757.example/a.geojson?token=RGSYNTH_signed&sig=RGSYNTH_sig",
            "https://move-ui757.example/a.geojson?token=exp%3D1700000000%7Eacl%3D%2F%2A%7Ehmac%3DRGSYNTH_sig",
            "https://other.invalid/a.geojson?token=RGSYNTH_bare",
        ] {
            let h = move_token_dialog("addUrl", url);
            assert!(h.query_by_label("Move token to a saved connection").is_none());
        }
    }

    #[test]
    fn move_token_requires_http_confirmation_and_rechecks_the_choice_before_submitting() {
        use egui_kittest::kittest::Queryable;
        let url = "http://move-ui757.example/{z}/{x}/{y}.png?token=RGSYNTH_http757";
        let mut h = move_token_dialog("addTiles", url);
        choose_move(&mut h);
        h.get_by_label("Move and Add").click();
        h.run_steps(3);
        assert!(h.state().session.map().tiles.is_empty());
        assert_eq!(h.state().dialogs.text, url);
        assert!(h.state().session.connections.find("Second").unwrap().auth.is_empty());
        h.get_by_label("Send the login over unencrypted http://").click();
        h.run_steps(2);
        h.state_mut().run("connection.edit", json!({"id":"Second","auth":"header","keyName":"X-Existing"})).unwrap();
        h.run_steps(3);
        h.get_by_label("Move and Add").click();
        h.run_steps(3);
        assert!(h.state().session.map().tiles.is_empty());
        assert_eq!(h.state().dialogs.text, url);
        assert_eq!(h.state().session.connections.find("Second").unwrap().auth, "header");
        assert!(h.state().session.connections.find("First").unwrap().auth.is_empty());
    }

    /// On the desktop with off-frame reads enabled, Add Delimited Text queues disk CSV reads
    /// through `readjob` instead of running `layer.addData` synchronously on the UI thread.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn add_csv_path_uses_background_read_queue() {
        use egui_kittest::kittest::Queryable;

        let dir = tempfile::tempdir().unwrap();
        let csv_path = dir.path().join("points.csv");
        std::fs::write(&csv_path, "lon,lat,name\n10,20,Alpha\n").unwrap();
        let path_str = csv_path.display().to_string();

        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        open_csv(&mut app, &path_str, CsvSource::Path(path_str.clone())).unwrap();
        let mut h = app_harness(app);
        h.run_steps(3);
        h.get_by_label("Add").click();
        h.run_steps(2);
        assert!(
            h.state().background_busy(),
            "desktop CSV path import should queue through readjob rather than running synchronously on the UI thread"
        );
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while crate::readjob::land(h.state_mut()) {
            assert!(std::time::Instant::now() < end, "background CSV read never landed");
            std::thread::yield_now();
        }
        assert!(h.state().session.map().layer_by_name("points").is_some());
    }

    /// A failed desktop background `readjob` for Add Delimited Text reopens the dialog with the
    /// file, explicit column picks, coordinate system, separator, and error intact.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn add_csv_background_failure_restores_file_picks_and_error() {
        use egui_kittest::kittest::Queryable;

        let dir = tempfile::tempdir().unwrap();
        let csv_path = dir.path().join("points.csv");
        std::fs::write(&csv_path, "lon,lat,name\n10,20,Alpha\n").unwrap();
        let path_str = csv_path.display().to_string();

        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        open_csv(&mut app, &path_str, CsvSource::Path(path_str.clone())).unwrap();
        app.dialogs.csv_picked = true;
        app.dialogs.a = "lon".into();
        app.dialogs.b = "lat".into();
        app.dialogs.text = "EPSG:99999999".into();
        app.dialogs.mode = ",";
        let mut h = app_harness(app);
        h.run_steps(2);
        h.get_by_label("Add").click();
        h.run_steps(2);
        assert!(h.state().background_busy());
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while crate::readjob::land(h.state_mut()) {
            assert!(std::time::Instant::now() < end, "background CSV read never landed");
            std::thread::yield_now();
        }
        let d = &h.state().dialogs;
        assert_eq!(d.open, Some("addCsv"), "failed background read should reopen Add Delimited Text");
        assert!(d.csv.as_ref().is_some_and(|f| f.name == path_str), "file must be restored");
        assert!(d.csv_picked && d.a == "lon" && d.b == "lat", "explicit picks must be restored: {} {}", d.a, d.b);
        assert_eq!(d.text, "EPSG:99999999");
        assert_eq!(d.mode, ",");
        assert!(d.error.is_some(), "failure reason must be shown in the dialog");
    }

    /// Explicit X/Y/WKT picks survive both a failed column read (invalid CRS) and a separator
    /// change, never quietly resetting `csv_picked` to Automatic.
    #[test]
    fn add_csv_preserves_explicit_picks_across_bad_crs_and_separator_change() {
        let mut d = Dialogs { csv_picked: true, a: "east".into(), b: "north".into(), ..Dialogs::default() };
        show_columns(&mut d, Err("unknown CRS".into()));
        assert!(d.csv_picked && d.a == "east" && d.b == "north", "failed read must keep explicit picks");
        assert!(d.list.is_empty() && d.error.as_deref() == Some("unknown CRS"));

        show_columns(&mut d, Ok(json!({"columns": ["a;b"], "x": "", "y": "", "wkt": "", "delimiter": ";"})));
        assert!(d.csv_picked && d.a == "east" && d.b == "north", "separator change must keep explicit picks");
        assert_eq!(d.mode, ";");
    }

    /// Pressing Enter inside Add Delimited Text's coordinate-system box commits the CRS edit
    /// without submitting Add.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn add_csv_enter_in_crs_box_commits_without_running_add() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;

        let dir = tempfile::tempdir().unwrap();
        let csv_path = dir.path().join("points.csv");
        std::fs::write(&csv_path, "X,Y,Longitude,Latitude\n1000000,200000,-74,40\n").unwrap();
        let path_str = csv_path.display().to_string();

        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        open_csv(&mut app, &path_str, CsvSource::Path(path_str.clone())).unwrap();
        let mut h = app_harness(app);
        h.run_steps(2);
        assert_eq!((&*h.state().dialogs.a, &*h.state().dialogs.b), ("Longitude", "Latitude"));
        h.get_by_role_and_label(Role::TextInput, "Coordinate system").click();
        h.run_steps(2);
        h.event(egui::Event::Text("EPSG:2263".into()));
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(h.state().dialogs.open, Some("addCsv"), "Enter in CRS box must not submit Add");
        assert!(!h.state().background_busy(), "Enter in CRS box must not queue layer.addData");
        assert!(!h.state().dialogs.csv_crs_dirty, "Enter in CRS box must commit the CRS edit");
        assert_eq!((&*h.state().dialogs.a, &*h.state().dialogs.b), ("X", "Y"), "committed CRS must refresh automatic columns");
    }

    /// Selecting Automatic after an explicit column pick rereads suggestions even when the
    /// separator does not change.
    #[test]
    fn add_csv_choosing_automatic_refreshes_inferred_columns() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;

        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        open_csv(&mut app, "points.csv", CsvSource::Bytes(b"Longitude,Latitude,chosen_x,chosen_y\n-74,40,10,20\n".to_vec())).unwrap();
        let mut h = app_harness(app);
        h.run_steps(3);
        assert_eq!((&*h.state().dialogs.a, &*h.state().dialogs.b), ("Longitude", "Latitude"));

        h.get_by_role_and_label(Role::ComboBox, "X column").click();
        h.run_steps(2);
        h.get_by_role_and_label(Role::Button, "chosen_x").click();
        h.run_steps(2);
        assert!(h.state().dialogs.csv_picked && h.state().dialogs.a == "chosen_x");

        h.get_by_role_and_label(Role::ComboBox, "X column").click();
        h.run_steps(2);
        h.get_by_role_and_label(Role::Button, "Automatic").click();
        h.run_steps(2);
        assert!(!h.state().dialogs.csv_picked, "choosing Automatic must clear explicit picks");
        assert_eq!(
            (&*h.state().dialogs.a, &*h.state().dialogs.b),
            ("Longitude", "Latitude"),
            "choosing Automatic must refresh inferred columns"
        );
    }

    /// A failed desktop background read never overwrites a newer Add Delimited Text dialog or
    /// another open dialog, while still reporting the failure as a session notice.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn add_csv_background_failure_does_not_overwrite_newer_dialog_and_notifies() {
        use egui_kittest::kittest::Queryable;

        let dir = tempfile::tempdir().unwrap();
        let csv_a = dir.path().join("first.csv");
        let csv_b = dir.path().join("second.csv");
        std::fs::write(&csv_a, "lon,lat,name\n10,20,A\n").unwrap();
        std::fs::write(&csv_b, "lon,lat,name\n30,40,B\n").unwrap();
        let path_a = csv_a.display().to_string();
        let path_b = csv_b.display().to_string();

        // Case 1: newer addCsv dialog opened while first read is in flight.
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        open_csv(&mut app, &path_a, CsvSource::Path(path_a.clone())).unwrap();
        app.dialogs.text = "EPSG:99999999".into();
        let mut h = app_harness(app);
        h.run_steps(2);
        h.get_by_label("Add").click();
        h.run_steps(2);
        assert!(h.state().background_busy());
        open_csv(h.state_mut(), &path_b, CsvSource::Path(path_b.clone())).unwrap();
        let mark = h.state().session.notice_mark();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while crate::readjob::land(h.state_mut()) {
            assert!(std::time::Instant::now() < end, "background CSV read never landed");
            std::thread::yield_now();
        }
        assert_eq!(h.state().dialogs.open, Some("addCsv"));
        assert!(h.state().dialogs.csv.as_ref().is_some_and(|f| f.name == path_b), "stale failure must not overwrite newer addCsv dialog");
        assert!(h.state().session.notices_since(mark).iter().any(|n| n.error), "failure must still emit an error notice");

        // Case 2: unrelated dialog opened while read is in flight.
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        open_csv(&mut app, &path_a, CsvSource::Path(path_a.clone())).unwrap();
        app.dialogs.text = "EPSG:99999999".into();
        let mut h = app_harness(app);
        h.run_steps(2);
        h.get_by_label("Add").click();
        h.run_steps(2);
        assert!(h.state().background_busy());
        h.state_mut().run("ui.dialog", json!({"name": "bookmark"})).unwrap();
        let mark = h.state().session.notice_mark();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while crate::readjob::land(h.state_mut()) {
            assert!(std::time::Instant::now() < end, "background CSV read never landed");
            std::thread::yield_now();
        }
        assert_eq!(h.state().dialogs.open, Some("bookmark"), "stale failure must not overwrite another open dialog");
        assert!(h.state().session.notices_since(mark).iter().any(|n| n.error), "failure must still emit an error notice");
    }

    /// Add Delimited Text submitted while `project.open` is in progress waits for the incoming
    /// project and lands there (with its completion preserved).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn add_csv_submitted_during_project_open_follows_opened_project() {
        use egui_kittest::kittest::Queryable;

        let dir = tempfile::tempdir().unwrap();
        let proj_path = dir.path().join("incoming.rgis");
        {
            let mut s = Session::new(rustgis_engine::Project::new("Incoming"));
            s.run("project.save", &json!({"path": proj_path.display().to_string()})).unwrap();
        }
        let csv_path = dir.path().join("points.csv");
        std::fs::write(&csv_path, "lon,lat,name\n10,20,Alpha\n").unwrap();
        let path_str = csv_path.display().to_string();

        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        app.run("project.open", json!({"path": proj_path.display().to_string()})).unwrap();
        open_csv(&mut app, &path_str, CsvSource::Path(path_str.clone())).unwrap();
        app.dialogs.text = "EPSG:3857".into();
        let mut h = app_harness(app);
        h.run_steps(2);
        h.get_by_label("Add").click();
        h.run_steps(2);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while crate::readjob::land(h.state_mut()) {
            assert!(std::time::Instant::now() < end, "deferred CSV read never landed");
            std::thread::yield_now();
        }
        assert_eq!(h.state().session.project.name, "incoming");
        assert!(
            h.state().session.map().layer_by_name("points").is_some(),
            "CSV submitted during project.open should land in the incoming project: {:?}",
            h.state().session.notices
        );
        assert!(
            h.state().ui.recent_crs.iter().any(|c| c == "EPSG:3857"),
            "deferred CSV completion should still remember the chosen CRS on success"
        );
    }

    /// Helper to attach an editable PostGIS layer with a known table name and baseline versions.
    fn add_postgis_layer(app: &mut RustGisApp, name: &str, table: &str) -> u32 {
        use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
        use rustgis_engine::map::source::{PostgisEdit, PostgisOrigin, versions_of};
        let mut ds = Dataset::new(name, GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        for (i, x) in [0.0, 1.0, 2.0].into_iter().enumerate() {
            ds.push(Some(Geometry::Point(Coord::new(x, 20.0))), vec![Value::Text("original".into())]);
            ds.features.edit_rows(|rows| {
                if let Some(f) = rows.get_mut(i) {
                    f.id = (i + 1) as u64;
                }
            });
        }
        let baseline = versions_of(ds.features.rows(), &Default::default(), &[(1, 1), (2, 1), (3, 1)].into_iter().collect());
        let id = app.session.map_mut().add_dataset(ds);
        app.session.map_mut().layer_mut(id).unwrap().postgis = Some(PostgisEdit {
            origin: PostgisOrigin { database: "postgres:host=127.0.0.1 dbname=test".into(), table: table.into(), family: None, crs: None },
            key: "id".into(),
            srid: 4326,
            writable: true,
            condition: None,
            limit: 1000,
            versions: baseline,
        });
        app.session.revision += 1;
        id
    }

    /// PostGIS Save/Discard dialogs distinguish duplicate layer names by numeric ID, refresh
    /// pending-edit counts as session revisions advance, and refuse stale targets when the map,
    /// project, or layer instance changes.
    #[test]
    fn postgis_edit_dialogs_track_layer_identity_and_refresh_counts() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("project.new", json!({})).unwrap();
        app.run("edit.enable", json!({"on": true})).unwrap();
        let upper = add_postgis_layer(&mut app, "Roads", "public.roads_upper");
        let lower = add_postgis_layer(&mut app, "Roads", "public.roads_lower");
        app.run("edit.setValue", json!({"layer": upper, "row": 0, "field": "name", "value": "u0"})).unwrap();
        app.run("edit.setValue", json!({"layer": lower, "row": 0, "field": "name", "value": "l0"})).unwrap();
        app.run("edit.setValue", json!({"layer": lower, "row": 1, "field": "name", "value": "l1"})).unwrap();
        app.run("layer.select", json!({"layer": lower})).unwrap();
        app.run("ui.dialog", json!({"name": "pgSave"})).unwrap();

        let mut h = app_harness(app);
        h.run_steps(3);
        assert_eq!(h.state().dialogs.list.first().map(String::as_str), Some("public.roads_lower"), "must target active duplicate by ID");
        assert_eq!(h.state().dialogs.list.get(2).map(String::as_str), Some("2"));

        // Further edits while the dialog stays open refresh the pending counts.
        h.state_mut().run("edit.setValue", json!({"layer": lower, "row": 2, "field": "name", "value": "l2"})).unwrap();
        h.run_steps(3);
        assert_eq!(h.state().dialogs.list.get(2).map(String::as_str), Some("3"), "open pgSave must refresh counts on revision change");

        h.state_mut().run("edit.undo", json!({})).unwrap();
        h.run_steps(3);
        assert_eq!(h.state().dialogs.list.get(2).map(String::as_str), Some("2"));

        // Switching the active map invalidates the captured PostGIS dialog target.
        h.state_mut().run("map.new", json!({"name": "Other"})).unwrap();
        h.run_steps(3);
        assert!(h.state().dialogs.list.is_empty());
        assert!(h.state().dialogs.error.as_deref().is_some_and(|e| e.contains("project or map changed")), "{:?}", h.state().dialogs.error);
        h.get_by_role_and_label(Role::Button, "Save").click();
        h.run_steps(3);
        assert_eq!(h.state().dialogs.open, Some("pgSave"));

        // Reopen on the original map, then replace the target layer at the same map-local ID.
        h.state_mut().run("map.activate", json!({"name": "Map"})).unwrap();
        h.state_mut().run("layer.select", json!({"layer": lower})).unwrap();
        h.state_mut().run("ui.dialog", json!({"name": "pgDiscard"})).unwrap();
        h.run_steps(3);
        assert_eq!(h.state().dialogs.list.first().map(String::as_str), Some("public.roads_lower"));
        assert_eq!(h.state().dialogs.list.get(2).map(String::as_str), Some("2"));
        // Remove the layer and add a new PostGIS layer reusing its ID (different instance).
        let old_instance = h.state().session.map().layer(lower).unwrap().instance_id();
        let pos = h.state().session.map().layers.iter().position(|l| l.id == lower).unwrap();
        let mut replacement = h.state().session.map().layers[pos].clone();
        replacement.postgis.as_mut().unwrap().origin.table = "public.roads_other".into();
        let fresh = rustgis_engine::map::Layer::new(lower, replacement.dataset);
        assert_ne!(fresh.instance_id(), old_instance);
        let mut fresh = fresh;
        fresh.postgis = replacement.postgis;
        h.state_mut().session.map_mut().layers[pos] = fresh;
        h.state_mut().session.revision += 1;
        h.run_steps(3);
        assert!(h.state().dialogs.list.is_empty());
        assert!(h.state().dialogs.error.as_deref().is_some_and(|e| e.contains("no longer available")), "{:?}", h.state().dialogs.error);
        h.get_by_role_and_label(Role::Button, "Discard").click();
        h.run_steps(3);
        assert_eq!(h.state().dialogs.open, Some("pgDiscard"));
    }

    /// Closing Add From Database or Export Features clears any typed password (`b`), and closing Add
    /// Delimited Text drops the held file (`csv`).
    #[test]
    fn closing_database_and_csv_dialogs_clears_transient_state() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;

        for dialog in ["addDatabase", "exportLayer"] {
            let mut app = RustGisApp::with_sample();
            app.session.active_layer = app.session.map().layers.first().map(|l| l.id);
            app.run("ui.dialog", json!({"name": dialog})).unwrap();
            app.dialogs.b = "ephemeral-secret".into();
            let mut h = app_harness(app);
            h.run_steps(3);
            h.get_by_role_and_label(Role::Button, "Cancel").click();
            h.run_steps(3);
            assert_eq!(h.state().dialogs.open, None);
            assert!(h.state().dialogs.b.is_empty(), "closing {dialog} must clear the password buffer");
        }

        let mut app = RustGisApp::with_sample();
        open_csv(&mut app, "points.csv", CsvSource::Bytes(b"lon,lat\n10,50\n".to_vec())).unwrap();
        assert!(app.dialogs.csv.is_some());
        let mut h = app_harness(app);
        h.run_steps(3);
        h.get_by_role_and_label(Role::Button, "Cancel").click();
        h.run_steps(3);
        assert_eq!(h.state().dialogs.open, None);
        assert!(h.state().dialogs.csv.is_none(), "closing addCsv must release the buffered file");
    }
}
