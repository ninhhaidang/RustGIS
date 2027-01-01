//! Desktop recovery records and the engine's restricted replay entry point.

use std::io::{self, Write};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Project, Session};

/// Bound the work and allocation of encoding a command on the window's thread.
pub const ENTRY_BYTES: usize = 256 << 10;

type Input = rustgis_data::provenance::Fingerprint;

/// The original ingress, without an actor's private identity.
#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
pub(crate) enum Caller {
    User,
    Assistant,
    Agent,
    Plugin,
    Imported,
}

#[derive(Deserialize, Serialize)]
enum Stop {
    Credential,
    Size,
    External,
    Context,
    View,
    Clipboard,
    RasterStyle,
    UncheckedData,
}

#[derive(Deserialize, PartialEq, Serialize)]
pub(crate) struct Shape {
    // Map and layer order are significant. Counts never read or hash a feature.
    layers: Vec<Vec<(u32, usize, usize)>>,
    tables: Vec<(u32, usize, usize)>,
}

impl Shape {
    pub(crate) fn of(project: &Project) -> Self {
        Self {
            layers: project
                .maps
                .iter()
                // Joined fields (#4161) aside: they are worked out between the record and the replay's look.
                .map(|m| m.layers.iter().map(|l| (l.id, l.dataset.features.len(), l.own_field_names().count())).collect())
                .collect(),
            tables: project.tables.iter().map(|t| (t.id, t.dataset.features.len(), t.dataset.fields.len())).collect(),
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Context {
    map: usize,
    layer: Option<u32>,
    layout: Option<usize>,
    editing: bool,
    layers: Vec<u32>,
    /// Selections are view state, so selecting features does not need its own journal record.
    selected: Vec<(u32, Vec<usize>)>,
    /// The rows selected in standalone tables (table id, rows), recorded as layer selections are. Absent in
    /// journals written before tables had a selection, which means none.
    #[serde(default)]
    table_selected: Vec<(u32, Vec<usize>)>,
    #[serde(default)]
    view: Option<ViewContext>,
}

#[derive(Deserialize, Serialize)]
struct ViewContext {
    size: (f64, f64),
    cameras: Vec<rustgis_map::Camera>,
    tiles: Vec<Vec<usize>>,
    presentation: Option<usize>,
    report: Option<usize>,
    notebook: Option<usize>,
}

impl ViewContext {
    fn take(s: &Session) -> Self {
        Self {
            size: s.view_size,
            cameras: s.project.maps.iter().map(|map| map.camera).collect(),
            tiles: s
                .project
                .maps
                .iter()
                .map(|map| map.tiles.iter().enumerate().filter_map(|(i, tile)| tile.selected.then_some(i)).collect())
                .collect(),
            presentation: s.active_presentation,
            report: s.active_report,
            notebook: s.active_notebook,
        }
    }

    fn apply(self, s: &mut Session) {
        s.view_size = self.size;
        s.active_presentation = self.presentation;
        s.active_report = self.report;
        s.active_notebook = self.notebook;
        for ((map, camera), picked) in s.project.maps.iter_mut().zip(self.cameras).zip(self.tiles) {
            map.camera = camera;
            let mut picked = picked.into_iter().peekable();
            for (i, tile) in map.tiles.iter_mut().enumerate() {
                tile.selected = picked.next_if_eq(&i).is_some();
            }
        }
    }
}

impl Context {
    fn of(s: &Session) -> Option<Self> {
        // Selection commands can consume UI picks in another map as well. This context
        // only captures feature selections in the active map.
        if s.project
            .maps
            .iter()
            .enumerate()
            .any(|(i, map)| i != s.project.active_map && map.layers.iter().any(|layer| !layer.selection.is_empty()))
        {
            return None;
        }
        let mut remaining = ENTRY_BYTES / 8;
        let mut selected = Vec::new();
        let mut table_selected = Vec::new();
        for table in &s.project.tables {
            if !table.selection.is_empty() {
                remaining = remaining.checked_sub(table.selection.len())?;
                table_selected.push((table.id, table.selection.clone()));
            }
        }
        for layer in &s.map().layers {
            if !layer.selection.is_empty() {
                remaining = remaining.checked_sub(layer.selection.len())?;
                selected.push((layer.id, layer.selection.clone()));
            }
        }
        Some(Self {
            map: s.project.active_map,
            layer: s.active_layer.filter(|id| s.map().layer(*id).is_some()),
            layout: s.active_layout,
            editing: s.map().editing.settings.enabled,
            layers: s.selected_layers().into_iter().filter(|id| s.map().layer(*id).is_some()).collect(),
            selected,
            table_selected,
            view: Some(ViewContext::take(s)),
        })
    }

    fn apply(self, s: &mut Session) -> Result<PreviousContext, &'static str> {
        if self.view.as_ref().is_some_and(|view| {
            let count = s.project.maps.len();
            view.cameras.len() != count
                || view.tiles.len() != count
                || view.size.0 <= 0.0
                || view.size.1 <= 0.0
                || view.cameras.iter().any(|camera| camera.res <= 0.0)
        }) {
            return Err("the map view is missing");
        }
        let previous_view = self.view.as_ref().map(|_| ViewContext::take(s));
        let map = s.project.maps.get_mut(self.map).ok_or("the map is missing")?;
        if self.layer.is_some_and(|id| map.layer(id).is_none())
            || self.layers.iter().any(|id| map.layer(*id).is_none())
            || self.selected.iter().any(|(id, rows)| map.layer(*id).is_none_or(|l| rows.iter().any(|row| *row >= l.dataset.features.len())))
            // A table's selection is kept ascending without repeats, which deleting rows relies on
            // (`follow_deleted_rows`), so a record that breaks that is refused like a missing row.
            || self.table_selected.iter().any(|(id, rows)| {
                s.project.tables.iter().find(|t| t.id == *id).is_none_or(|t| rows.iter().any(|row| *row >= t.dataset.features.len()))
                    || rows.windows(2).any(|pair| pair.first() >= pair.get(1))
            })
        {
            return Err("the selection is missing");
        }
        let previous = PreviousContext {
            map: s.project.active_map,
            changed_map: self.map,
            layer: s.active_layer,
            layout: s.active_layout,
            open_layout: s.project.open_layout,
            editing: std::mem::replace(&mut map.editing.settings.enabled, self.editing),
            layers: std::mem::take(&mut s.layer_selection),
            selection_of: s.layer_selection_of,
            view: previous_view,
            selected: map
                .layers
                .iter_mut()
                .filter(|layer| !layer.selection.is_empty())
                .map(|layer| (layer.id, std::mem::take(&mut layer.selection)))
                .collect(),
            tables: s
                .project
                .tables
                .iter_mut()
                .filter(|table| !table.selection.is_empty())
                .map(|table| (table.id, std::mem::take(&mut table.selection)))
                .collect(),
        };
        for (id, rows) in self.selected {
            if let Some(layer) = map.layer_mut(id) {
                layer.selection = rows;
            }
        }
        for (id, rows) in self.table_selected {
            if let Some(table) = s.project.tables.iter_mut().find(|t| t.id == id) {
                table.selection = rows;
            }
        }
        s.project.active_map = self.map;
        s.set_layer_selection(self.layers, self.layer);
        s.active_layout = self.layout.filter(|i| *i < s.project.layouts.len());
        if let Some(view) = self.view {
            view.apply(s);
        }
        Ok(previous)
    }
}

struct PreviousContext {
    map: usize,
    changed_map: usize,
    layer: Option<u32>,
    layout: Option<usize>,
    open_layout: Option<usize>,
    editing: bool,
    layers: Vec<u32>,
    selection_of: Option<u32>,
    view: Option<ViewContext>,
    selected: Vec<(u32, Vec<usize>)>,
    tables: Vec<(u32, Vec<usize>)>,
}

impl PreviousContext {
    fn restore(self, s: &mut Session) {
        if let Some(map) = s.project.maps.get_mut(self.changed_map) {
            map.editing.settings.enabled = self.editing;
            map.clear_selection();
            for (id, rows) in self.selected {
                if let Some(layer) = map.layer_mut(id) {
                    layer.selection = rows;
                }
            }
        }
        for table in &mut s.project.tables {
            table.selection.clear();
        }
        for (id, rows) in self.tables {
            if let Some(table) = s.project.tables.iter_mut().find(|t| t.id == id) {
                table.selection = rows;
            }
        }
        s.project.active_map = self.map;
        s.active_layer = self.layer;
        s.active_layout = self.layout;
        s.project.open_layout = self.open_layout;
        s.layer_selection = self.layers;
        s.layer_selection_of = self.selection_of;
        if let Some(view) = self.view {
            view.apply(s);
        }
    }
}

/// The shell only sees an encoded, credential-checked entry or a checkpoint request.
pub enum Recorded {
    Base,
    Entry { bytes: Vec<u8>, checkpoint: bool, before: u64 },
    Gap,
}

/// Installed only by the native shell that owns recovery.
pub type Observe = Box<dyn FnMut(&Session, Recorded) + Send>;

/// The local project file that supplied a saved state. The stamp comes from the bytes and
/// handle used by the original open or save.
pub(crate) struct SavedBase {
    pub(crate) state: u64,
    pub(crate) unsaved_marks: u64,
    pub(crate) path: std::path::PathBuf,
    pub(crate) name: String,
    pub(crate) stamp: FileStamp,
}

type FileStamp = rustgis_data::provenance::FileStamp;

impl Session {
    /// Enables observing future opens and saves while desktop autosave is on.
    pub fn set_recovery_file_capture(&mut self, enabled: bool) {
        self.capture_recovery_file = enabled;
        if !enabled {
            self.recovery_file = None;
        }
    }

    pub(crate) fn remember_recovery_file(&mut self, path: &std::path::Path, stamp: Option<FileStamp>) {
        self.recovery_file = stamp.map(|stamp| SavedBase {
            state: self.state,
            unsaved_marks: self.unsaved_marks,
            path: path.to_owned(),
            name: self.project.name.clone(),
            stamp,
        });
    }

    /// Changes made outside Undo, such as a published layer's new sync state.
    pub fn recovery_unsaved_marks(&self) -> u64 {
        self.unsaved_marks
    }

    /// File-backed recovery is only valid at the exact state supplied by a successful open
    /// or save, and only when its path can be kept without private details.
    pub fn recovery_file(&self, state: u64) -> Option<(&str, &str, &FileStamp)> {
        let base = self
            .recovery_file
            .as_ref()
            .filter(|b| b.state == state && b.unsaved_marks == self.unsaved_marks && self.path.as_ref() == Some(&b.path))?;
        let path = base.path.to_str()?;
        (path.len() <= 4096
            && matches!(
                crate::project_log::journal_privacy("project.open", &serde_json::json!({"path": path})),
                crate::project_log::JournalPrivacy::Checked
            ))
        .then_some((path, &base.name, &base.stamp))
    }
}

#[derive(Deserialize, Serialize)]
struct Record<P> {
    command: String,
    revision: u64,
    before: u64,
    after: u64,
    caller: Caller,
    parameters: P,
    read_without_style: bool,
    stop: Option<Stop>,
    inputs: Vec<Input>,
    context: Option<Context>,
    shape: Option<Shape>,
    merge: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    new_map_basemap: Option<rustgis_map::Basemap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    new_map_paper: Option<rustgis_map::Rgba>,
}

/// Before-state captured only for outermost commands while the desktop opted in.
pub(crate) struct Before {
    opened: u64,
    saved: Option<u64>,
    state: u64,
    caller: Caller,
    context: Option<Context>,
    merge: Option<u64>,
    new_map_basemap: Option<rustgis_map::Basemap>,
    new_map_paper: Option<rustgis_map::Rgba>,
    map_uses_view: bool,
    restores: u64,
}

impl Before {
    pub(crate) fn capture(s: &Session, id: &str, params: &Value) -> Option<Self> {
        if s.on_journal.is_none() || !(id == "host.addLayer" || crate::project_log::is_logged(s, id, params)) {
            return None;
        }
        let merge = s.merge.as_ref().map(|_| if s.merge == s.merged && !s.undo.is_empty() { s.journal_group } else { s.revision });
        Some(Self {
            opened: s.opened,
            saved: s.saved,
            state: s.state,
            caller: s.journal_caller(id),
            context: Context::of(s),
            merge,
            // For every command: adding a layer can put a map on them too, or make one.
            new_map_basemap: s.new_map_basemap,
            new_map_paper: s.new_map_paper,
            map_uses_view: id == "map.new" && (s.project.coordinate_system.is_some() || s.new_map_view != (None, None)),
            restores: s.restores,
        })
    }

    pub(crate) fn record(self, s: &mut Session, id: &str, params: &Value, outcome: &crate::CmdResult) {
        let event = if outcome.is_ok()
            && (self.opened != s.opened
                || !s.dirty() && (self.saved != s.saved || self.state != s.state || matches!(id, "project.save" | "project.saveAs")))
        {
            Recorded::Base
        } else if self.state != s.state || self.saved != s.saved {
            s.journal_group = self.merge.unwrap_or(s.revision);
            let caller = s.journal_command_caller.take();
            Self { caller: caller.unwrap_or(self.caller), ..self }.entry(s, id, params, outcome)
        } else {
            return;
        };
        if let Some(mut observer) = s.on_journal.take() {
            observer(s, event);
            s.on_journal = Some(observer);
        }
    }

    fn entry(self, s: &Session, id: &str, params: &Value, outcome: &crate::CmdResult) -> Recorded {
        // Use registry ids. A plugin id is externally supplied and can contain sensitive text.
        let command = s.registry.get(id).map_or("Plugin", |spec| spec.id).to_string();
        let mut record = Record {
            command,
            revision: s.revision,
            before: self.state,
            after: s.state,
            caller: self.caller,
            parameters: &Value::Null,
            read_without_style: outcome.as_ref().is_ok_and(|v| v.get("qgisStyle").is_none()),
            stop: None,
            inputs: Vec::new(),
            context: None,
            shape: None,
            merge: self.merge,
            new_map_basemap: self.new_map_basemap,
            new_map_paper: self.new_map_paper,
        };
        // Check size before applying the log's document-aware redactors, which inspect full text.
        record.inputs = rustgis_data::provenance::current();
        use crate::project_log::JournalPrivacy;
        record.stop = if !bounded_depth(params, 0, &mut (ENTRY_BYTES / 2)) || encode(params).is_err() {
            Some(Stop::Size)
        } else if record.inputs.iter().any(crate::project_log::private_fingerprint) {
            Some(Stop::Credential)
        } else {
            match crate::project_log::journal_privacy(id, params) {
                JournalPrivacy::Credential => Some(Stop::Credential),
                JournalPrivacy::Unchecked => Some(Stop::UncheckedData),
                JournalPrivacy::Checked => {
                    if self.caller != Caller::User
                        || reaches_outside(s, id, params) && !verified_read(id, params, &record.inputs, record.read_without_style)
                    {
                        Some(Stop::External)
                    } else if let Some(stop) = transient_input(id, params, self.map_uses_view) {
                        Some(stop)
                    } else if id == "layer.addDataBytes"
                        && s.raster_defaults != rustgis_map::RasterDefaults::default()
                        && crate::cmd::ps(params, "fileName")
                            .and_then(crate::cmd::raster::bytes_file_name)
                            .is_some_and(|name| rustgis_data::raster::is_raster_name(name) || rustgis_data::raster::hdf4::is_hdf_name(name))
                    {
                        // This style is an app preference, outside the recovered project.
                        Some(Stop::RasterStyle)
                    } else if outcome.is_err() || self.context.is_none() || params.get("ran").is_some() || id == "gp.finish" {
                        Some(Stop::Context)
                    } else {
                        None
                    }
                }
            }
        };
        if record.stop.is_none() {
            record.parameters = params;
            record.context = self.context;
            record.shape = Some(Shape::of(&s.project));
            if let Ok(bytes) = encode(&record) {
                // A later checkpoint keeps imported data even if its input file goes away.
                // Replaying can't restore a checkpoint, by itself or in a script.
                let restored = self.restores != s.restores;
                let checkpoint = !record.inputs.is_empty() || matches!(id, "edit.undo" | "edit.redo") || restored;
                return Recorded::Entry { bytes, checkpoint, before: self.state };
            }
            record.stop = Some(Stop::Size);
        }
        record.parameters = &Value::Null;
        record.context = None;
        record.shape = None;
        if !matches!(record.stop, Some(Stop::External)) {
            record.inputs.clear();
        }
        let encoded = encode(&record).or_else(|_| {
            record.stop = Some(Stop::Size);
            record.inputs.clear();
            encode(&record)
        });
        match encoded {
            Ok(bytes) => Recorded::Entry { bytes, checkpoint: true, before: self.state },
            Err(_) => Recorded::Gap,
        }
    }
}

/// These edits consume view or clipboard state that ordinary navigation and Copy don't record.
fn transient_input(id: &str, p: &Value, map_uses_view: bool) -> Option<Stop> {
    let text = |key| p.get(key).and_then(Value::as_str);
    match id {
        "layout.frameZoom" if matches!(text("to").unwrap_or("view"), "view" | "selection") => Some(Stop::View),
        "layout.addFrame" | "layout.publication" => Some(Stop::View),
        "layout.new" if text("template").unwrap_or("map") != "blank" => Some(Stop::View),
        "map.new" if map_uses_view => Some(Stop::View),
        _ if crate::cmd::clipboard::pastes_session_clipboard(id, p) => Some(Stop::Clipboard),
        _ => None,
    }
}

fn bounded_depth(value: &Value, depth: usize, budget: &mut usize) -> bool {
    // Match the session log's maximum redaction depth. Reject deeper payloads rather than
    // persisting strings the secret checks would have omitted.
    let Some(remaining) = budget.checked_sub(1) else { return false };
    *budget = remaining;
    match value {
        Value::Object(obj) => depth < 8 && obj.values().all(|v| bounded_depth(v, depth + 1, budget)),
        Value::Array(items) => depth < 8 && items.iter().all(|v| bounded_depth(v, depth + 1, budget)),
        _ => true,
    }
}

/// Use the same effects as imported-item checks, including the parameter checks.
/// A private journal has checked dispatch too, so it does not use imported items'
/// lexical fallback for verbs such as "add", which would catch ordinary feature edits.
fn reaches_outside(s: &Session, id: &str, params: &Value) -> bool {
    s.registry.get(id).is_none_or(|spec| crate::policy::command_effects(spec, params).reaches_outside_project())
}

/// A read-only exception to the external-effect gate. The GeoJSON path reads just the file
/// when it is small and no optional style beside it was applied.
fn verified_read(id: &str, params: &Value, inputs: &[Input], read_without_style: bool) -> bool {
    let [input] = inputs else { return false };
    id == "layer.addData"
        && read_without_style
        && params.get("stream").and_then(crate::cmd::bool_value) != Some(true)
        && input.sha256.is_some()
        && input.size.is_some_and(|n| n <= 8 << 20)
        && params.get("path").and_then(Value::as_str).is_some_and(|p| {
            p.to_ascii_lowercase().ends_with(".geojson") && std::path::absolute(p).is_ok_and(|p| p.to_str() == Some(&input.path))
        })
}

fn encode<T: Serialize>(value: &T) -> serde_json::Result<Vec<u8>> {
    struct Bounded(Vec<u8>);
    impl Write for Bounded {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes.len() > ENTRY_BYTES.saturating_sub(self.0.len()) {
                return Err(io::Error::other("journal record exceeds its size limit"));
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut out = Bounded(Vec::new());
    serde_json::to_writer(&mut out, value)?;
    Ok(out.0)
}

pub(crate) struct Check {
    pub(crate) shape: Shape,
    /// An exception only for a read matched to these exact inputs. The engine checks the
    /// fingerprints gathered from the handles it actually opened before committing the edit.
    pub(crate) inputs: Option<Vec<Input>>,
}

/// Why a stored command did not run, with the registered command name for the recovery report.
pub struct Refusal {
    pub command: String,
    pub reason: String,
    pub external: bool,
}

impl Session {
    /// Reuses the first edit's existing undo snapshot as the starting point for an untitled project.
    pub fn recovery_before(&self, state: u64) -> Option<&Project> {
        self.undo.last().filter(|step| step.4 == state).map(|step| &step.0)
    }

    /// Records that recovery left commands unapplied, including the replayed prefix count.
    pub fn notify_recovery_stopped(&mut self, text: String) {
        self.notify_loss(rustgis_data::loss::LossCode::DroppedRecoveryCommands, text.into());
    }

    /// Installs the recovered project and its Undo and Redo steps into the live desktop session.
    /// Returns the offset applied to those states so its journal can continue recording.
    pub fn adopt_recovery(&mut self, mut recovered: Self) -> Result<u64, String> {
        use std::mem::take;
        crate::cmd::project::install_replayed_project(self, take(&mut recovered.project))?;
        crate::cmd::connections::resolve_project(self);
        for notice in recovered.take_said(crate::notice_text::NoticeText::term("Recover Project")) {
            self.relay_notice(notice);
        }
        let offset = self.states;
        let offset_state = |state: u64| offset.wrapping_add(state);
        for step in recovered.undo.iter_mut().chain(&mut recovered.redo) {
            step.4 = offset_state(step.4);
        }
        self.undo = recovered.undo;
        self.undo_height = self.undo.len() as u64;
        self.redo = recovered.redo;
        self.states = offset_state(recovered.states);
        self.state = offset_state(recovered.state);
        self.active_layer = recovered.active_layer;
        self.active_layout = recovered.active_layout;
        self.constructions = recovered.constructions;
        self.edit_counts = recovered.edit_counts;
        self.terrain_blocks_checked = recovered.terrain_blocks_checked;
        self.restore_recovery_paths(recovered.path, recovered.opened_package);
        self.revision = self.revision.wrapping_add(1);
        self.trim_undo_memory();
        self.undo_memory.publish(&self.project, &self.undo, &self.redo, self.state);
        Ok(offset)
    }
}

/// Rebuilds Undo history, refusing to take Undo or Redo steps outside the known base.
pub struct Replay {
    states: std::collections::BTreeMap<u64, u64>,
    previous: u64,
}

impl Replay {
    pub fn new(base: u64, s: &Session) -> Self {
        Self { states: [(base, s.state())].into(), previous: base }
    }

    /// Keeps prior Undo targets usable when recording resumes under the new session's IDs.
    pub fn continue_after_restore(&mut self, s: &mut Session, offset: u64) -> bool {
        if s.states.checked_add(offset).is_none() {
            return false;
        }
        self.states = self.states.values().map(|&state| (offset + state, state)).collect();
        self.previous = offset + s.state();
        s.merged = None;
        true
    }

    /// Runs one bounded record. Errors or mismatched shapes never commit an edit.
    pub fn step(&mut self, s: &mut Session, bytes: &[u8]) -> Result<(), Refusal> {
        let record: Record<Value> = serde_json::from_slice(bytes).map_err(|_| Refusal {
            command: String::new(),
            reason: "the record of your changes is damaged".into(),
            external: false,
        })?;
        let spec = s.registry.get(record.command.as_str()).copied();
        let command = spec.map_or("unavailable command", |spec| spec.id);
        let refuse = |reason: &str| Refusal { command: command.into(), reason: reason.into(), external: false };
        if matches!(record.stop, Some(Stop::Credential)) {
            return Err(refuse("it used a password or other private detail"));
        }
        if record.caller != Caller::User {
            return Err(refuse("you didn't run it directly"));
        }
        if matches!(record.stop, Some(Stop::External)) {
            return Err(Refusal { external: true, ..refuse(crate::policy::JOURNAL_EXTERNAL) });
        }
        if matches!(record.stop, Some(Stop::Size)) {
            return Err(refuse("it was too large to record"));
        }
        let id = spec.map_or("", |spec| spec.id);
        let stop = record.stop.or_else(|| transient_input(id, &record.parameters, s.project.coordinate_system.is_some()));
        match stop {
            Some(Stop::View) => return Err(refuse("it used the map view at the time")),
            Some(Stop::Clipboard) => return Err(refuse("it used what was copied at the time")),
            Some(Stop::RasterStyle) => return Err(refuse("it used your default raster style")),
            Some(Stop::UncheckedData) => return Err(refuse("it used data that couldn't be kept safely")),
            Some(_) => return Err(refuse("it wasn't recorded in full")),
            None => {}
        }
        if record.inputs.iter().any(|i| !rustgis_data::provenance::still_matches(i)) {
            let reason = if rustgis_data::progress::check().is_err() { "you cancelled" } else { "a file it read has changed" };
            return Err(refuse(reason));
        }
        let (Some(spec), Some(context), Some(shape)) = (spec, record.context, record.shape) else {
            return Err(refuse("it wasn't recorded in full"));
        };
        let (id, mut params) = (spec.id, record.parameters);
        if context.view.is_none() {
            return Err(refuse("it wasn't recorded in full"));
        }
        if record.before != self.previous {
            return Err(refuse("an earlier change is missing"));
        }
        let local_read = verified_read(id, &params, &record.inputs, record.read_without_style);
        if local_read && let Some(object) = params.as_object_mut() {
            // Do not start reading a style that appeared after the original import.
            object.insert("qgisStyle".into(), Value::Bool(false));
        }
        if reaches_outside(s, id, &params) && !local_read {
            return Err(Refusal { external: true, ..refuse(crate::policy::JOURNAL_EXTERNAL) });
        }
        let history = match id {
            "edit.undo" => Some(s.undo.last()),
            "edit.redo" => Some(s.redo.last()),
            _ => None,
        };
        if let Some(step) = history {
            if !step.is_some_and(|step| self.states.get(&record.after) == Some(&step.4) && Shape::of(&step.0) == shape) {
                return Err(refuse("it undoes or redoes a change from before the last autosave"));
            }
        } else if !spec.changes_project() || !spec.mutates {
            return Err(refuse("it can't be repeated safely"));
        }
        if id == "project.restore" {
            return Err(refuse("it went back to a checkpoint, which isn't kept after RustGIS closes"));
        }
        let previous_context = context.apply(s).map_err(refuse)?;
        let previous_look = (s.new_map_basemap, s.new_map_paper);
        if id == "map.new" || record.new_map_basemap.is_some() {
            (s.new_map_basemap, s.new_map_paper) = (record.new_map_basemap, record.new_map_paper);
        }
        let previous_merge = s.merge.take();
        if let Some(group) = record.merge {
            s.merge_undo(format!("recovery {group}"));
        }
        s.journal_replay = Some(Check { shape, inputs: local_read.then_some(record.inputs) });
        let result = s.run(id, &params);
        s.journal_replay = None;
        (s.new_map_basemap, s.new_map_paper) = previous_look;
        s.merge = previous_merge;
        if let Err(reason) = result {
            previous_context.restore(s);
            return Err(Refusal { external: reason == crate::policy::JOURNAL_EXTERNAL, ..refuse(&reason) });
        }
        self.states.insert(record.after, s.state());
        self.previous = record.after;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    #[test]
    fn rejects_credentials_external_effects_and_wrong_counts() {
        let mut s = Session::new(Project::default());
        let captured = Arc::new(Mutex::new(None));
        let out = captured.clone();
        s.on_journal = Some(Box::new(move |_, event| *out.lock().unwrap() = Some(event)));
        let mut restored = Session::new(Project::default());
        restored.map_mut().editing.settings.enabled = false;
        let mut replay = Replay::new(s.state(), &restored);
        s.run("layer.template", &json!({"template":"points","name":"Sites","password":"synthetic-test-value"})).unwrap();
        let Recorded::Entry { bytes, checkpoint, .. } = captured.lock().unwrap().take().unwrap() else { panic!("no entry") };
        assert!(checkpoint);
        assert!(!String::from_utf8_lossy(&bytes).contains("synthetic-test-value"));
        assert!(replay.step(&mut restored, &bytes).err().unwrap().reason.contains("password"));
        assert!(restored.map().layers.is_empty());

        s.run("project.new", &Value::Null).unwrap();
        let mut replay = Replay::new(s.state(), &restored);
        s.run("layer.template", &json!({"template":"points","name":"Sites"})).unwrap();
        let Recorded::Entry { bytes, .. } = captured.lock().unwrap().take().unwrap() else { panic!("no entry") };
        let original: Value = serde_json::from_slice(&bytes).unwrap();
        let mut record = original.clone();
        record["command"] = json!("share.exportMap");
        record["parameters"] = json!({"path":"unused.png"});
        record["context"]["editing"] = true.into();
        assert!(replay.step(&mut restored, &encode(&record).unwrap()).err().unwrap().external);
        assert!(!restored.map().editing.settings.enabled);
        let mut record = original.clone();
        record["stop"] = json!("External");
        record["inputs"] = json!([{"path":"missing","size":42,"sha256":"mismatch"}]);
        let refusal = replay.step(&mut restored, &encode(&record).unwrap()).err().unwrap();
        assert!(refusal.external);
        assert_eq!(refusal.reason, crate::policy::JOURNAL_EXTERNAL);
        let mut record = original.clone();
        record["context"]["layers"] = json!([999]);
        assert!(replay.step(&mut restored, &encode(&record).unwrap()).err().unwrap().reason.contains("selection"));
        let mut record = original.clone();
        record["caller"] = json!("Assistant");
        assert!(replay.step(&mut restored, &encode(&record).unwrap()).err().unwrap().reason.contains("directly"));
        let mut record = original;
        record["shape"]["layers"] = json!([[]]);
        record["context"]["editing"] = true.into();
        assert!(replay.step(&mut restored, &encode(&record).unwrap()).err().unwrap().reason.contains("different result"));
        assert!(restored.map().layers.is_empty() && restored.undo_label().is_none());
        assert!(!restored.map().editing.settings.enabled);
        replay.step(&mut restored, &bytes).unwrap_or_else(|e| panic!("{}", e.reason));
        assert!(restored.map().layer_by_name("Sites").is_some());
    }
    #[test]
    fn a_run_while_a_table_has_selected_rows_is_not_recorded_for_replay() {
        let mut s = Session::new(Project::default());
        let text = "name,v\nA,2\nB,8\n";
        s.run("layer.addDataText", &json!({"fileName": "pts.csv", "text": text})).unwrap();
        let captured = Arc::new(Mutex::new(None));
        let out = captured.clone();
        s.on_journal = Some(Box::new(move |_, event| *out.lock().unwrap() = Some(event)));
        let stop = |s: &mut Session| {
            s.run("layer.template", &json!({"template":"points","name":"Sites"})).unwrap();
            let Recorded::Entry { bytes, .. } = captured.lock().unwrap().take().unwrap() else { panic!("no entry") };
            let record: Value = serde_json::from_slice(&bytes).unwrap();
            record["stop"].clone()
        };
        assert_eq!(stop(&mut s), Value::Null, "nothing selected: recorded in full");
        s.run("select.byAttributes", &json!({"table": "pts", "where": "v > 5"})).unwrap();
        assert!(!s.project.tables[0].selection.is_empty());
        assert_eq!(stop(&mut s), Value::Null, "a table's selection is in the context: recorded in full");
        s.run("select.clear", &Value::Null).unwrap();
        assert_eq!(stop(&mut s), Value::Null, "cleared: recorded in full");
    }

    #[test]
    fn an_unrelated_layer_edit_is_replayed_while_a_table_has_selected_rows() {
        let mut s = Session::new(Project::default());
        s.run("layer.addDataText", &json!({"fileName": "pts.csv", "text": "name,v\nA,2\nB,8\n"})).unwrap();
        s.run("select.byAttributes", &json!({"table": "pts", "where": "v > 5"})).unwrap();
        let selected = s.project.tables[0].selection.clone();
        assert!(!selected.is_empty());
        let mut restored = Session::new(s.project.clone());
        restored.project.tables[0].selection.clear();
        let mut replay = Replay::new(s.state(), &restored);
        let captured = Arc::new(Mutex::new(None));
        let out = captured.clone();
        s.on_journal = Some(Box::new(move |_, event| *out.lock().unwrap() = Some(event)));
        s.run("layer.template", &json!({"template":"points","name":"Sites"})).unwrap();
        let Recorded::Entry { bytes, .. } = captured.lock().unwrap().take().unwrap() else { panic!("no entry") };
        let record: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(record["stop"], Value::Null, "recorded in full");
        // A record naming a row the table doesn't have is refused, not applied.
        let mut bad = record;
        bad["context"]["table_selected"] = json!([[s.project.tables[0].id, [999]]]);
        let refusal = replay.step(&mut restored, &encode(&bad).unwrap()).err().unwrap();
        assert!(refusal.reason.contains("selection"), "{}", refusal.reason);
        // So is one whose rows are out of order or repeated: deleting rows relies on the order.
        for rows in [json!([1, 0]), json!([0, 0])] {
            bad["context"]["table_selected"] = json!([[s.project.tables[0].id, rows]]);
            let refusal = replay.step(&mut restored, &encode(&bad).unwrap()).err().unwrap();
            assert!(refusal.reason.contains("selection"), "{}", refusal.reason);
        }
        replay.step(&mut restored, &bytes).unwrap_or_else(|e| panic!("{}", e.reason));
        assert!(restored.map().layer_by_name("Sites").is_some());
        assert_eq!(restored.project.tables[0].selection, selected, "the replay sets the recorded rows, as it does for a layer");
        // Once the selection is cleared, the next edit is recorded and replayed as before.
        s.run("select.clear", &Value::Null).unwrap();
        if let Some(Recorded::Entry { bytes, .. }) = captured.lock().unwrap().take() {
            replay.step(&mut restored, &bytes).unwrap_or_else(|e| panic!("{}", e.reason));
        }
        assert!(restored.project.tables[0].selection.is_empty());
        s.run("layer.template", &json!({"template":"points","name":"Sites 2"})).unwrap();
        let Recorded::Entry { bytes, .. } = captured.lock().unwrap().take().unwrap() else { panic!("no entry") };
        let record: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(record["stop"], Value::Null);
        assert_eq!(record["context"]["table_selected"], json!([]));
        replay.step(&mut restored, &bytes).unwrap_or_else(|e| panic!("{}", e.reason));
        assert!(restored.map().layer_by_name("Sites 2").is_some());
    }

    #[test]
    fn a_layer_that_ends_a_drawings_map_is_replayed_on_the_same_basemap() {
        use rustgis_map::{Basemap, Projection, Rgba};
        let mut live = Session::new(Project::default());
        live.run("map.projection", &json!({"type": "engineering"})).unwrap();
        let mut restored = Session::new(live.project.clone());
        let mut replay = Replay::new(live.state(), &restored);
        let captured = Arc::new(Mutex::new(None));
        let out = captured.clone();
        live.on_journal = Some(Box::new(move |_, event| *out.lock().unwrap() = Some(event)));
        let paper = Rgba::rgb(0x66, 0x33, 0x44);
        (live.new_map_basemap, live.new_map_paper) = (Some(Basemap::Blank), Some(paper));
        let text = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
        live.run("layer.addDataText", &json!({"fileName": "Sites.geojson", "text": text})).unwrap();
        assert_eq!(live.map().projection, Projection::WebMercator);
        let Recorded::Entry { bytes, .. } = captured.lock().unwrap().take().unwrap() else { panic!("no entry") };
        replay.step(&mut restored, &bytes).unwrap_or_else(|e| panic!("{}", e.reason));
        for s in [&live, &restored] {
            assert_eq!((s.map().basemap, s.map().paper), (Basemap::Blank, Some(paper)));
        }
    }

    #[test]
    fn map_new_reuses_its_theme_and_transient_edits_require_a_copy() {
        use rustgis_map::Basemap;
        let mut live = Session::new(Project::default());
        live.map_mut().basemap = Basemap::Blank;
        let mut restored = Session::new(live.project.clone());
        let mut replay = Replay::new(live.state(), &restored);
        let captured = Arc::new(Mutex::new(None));
        let out = captured.clone();
        live.on_journal = Some(Box::new(move |_, event| *out.lock().unwrap() = Some(event)));
        live.new_map_basemap = Some(Basemap::Midnight);
        live.run("map.new", &Value::Null).unwrap();
        let Recorded::Entry { bytes, checkpoint, .. } = captured.lock().unwrap().take().unwrap() else { panic!("no entry") };
        assert!(!checkpoint);
        replay.step(&mut restored, &bytes).unwrap_or_else(|e| panic!("{}", e.reason));
        assert_eq!(restored.map().basemap, Basemap::Midnight);

        // One put at a setup's extent depends on the view's size, so it is saved whole.
        live.new_map_view.1 = Some(rustgis_geom::Extent::new(-10.0, 35.0, 30.0, 60.0));
        live.run("map.new", &Value::Null).unwrap();
        let Recorded::Entry { checkpoint, .. } = captured.lock().unwrap().take().unwrap() else { panic!("no entry") };
        assert!(checkpoint);
        live.run("edit.undo", &Value::Null).unwrap();
        live.new_map_view.1 = None;

        // The blank basemap's paper goes with it, and what the replaying session has comes back.
        let paper = rustgis_map::Rgba::rgb(0x66, 0x33, 0x44);
        (live.new_map_basemap, live.new_map_paper) = (Some(Basemap::Blank), Some(paper));
        live.run("map.new", &Value::Null).unwrap();
        let Recorded::Entry { bytes, .. } = captured.lock().unwrap().take().unwrap() else { panic!("no entry") };
        replay.step(&mut restored, &bytes).unwrap_or_else(|e| panic!("{}", e.reason));
        assert_eq!((restored.map().basemap, restored.map().paper), (Basemap::Blank, Some(paper)));
        assert_eq!((restored.new_map_basemap, restored.new_map_paper), (None, None));

        live.run("layout.new", &Value::Null).unwrap();
        let Recorded::Entry { bytes, checkpoint, .. } = captured.lock().unwrap().take().unwrap() else { panic!("no entry") };
        assert!(checkpoint);
        assert!(replay.step(&mut restored, &bytes).err().unwrap().reason.contains("map view"));
        assert!(restored.project.layouts.is_empty());

        let mut old_record: Value = serde_json::from_slice(&bytes).unwrap();
        old_record["command"] = json!("edit.paste");
        old_record["stop"] = Value::Null;
        assert!(replay.step(&mut restored, &encode(&old_record).unwrap()).err().unwrap().reason.contains("copied"));
    }

    #[test]
    fn replay_uses_the_live_view_and_checks_uploaded_data_and_the_layer_clipboard() {
        use base64::Engine as _;
        let mut live = Session::new(Project::default());
        let mut restored = Session::new(live.project.clone());
        let mut replay = Replay::new(live.state(), &restored);
        let captured = Arc::new(Mutex::new(None));
        let out = captured.clone();
        live.on_journal = Some(Box::new(move |_, event| *out.lock().unwrap() = Some(event)));
        let entry = || {
            let Recorded::Entry { bytes, checkpoint, .. } = captured.lock().unwrap().take().unwrap() else { panic!("no entry") };
            (bytes, checkpoint)
        };

        live.map_mut().camera.res *= 0.5;
        live.run("bookmark.add", &json!({"name":"Here"})).unwrap();
        replay.step(&mut restored, &entry().0).unwrap_or_else(|e| panic!("{}", e.reason));
        assert_eq!(restored.map().bookmarks[0].camera, live.map().bookmarks[0].camera);

        let geojson = format!(
            r#"{{"type":"FeatureCollection","features":[{{"type":"Feature","properties":{{"description":"{}"}},"geometry":{{"type":"Point","coordinates":[1,2]}}}}]}}"#,
            "a harmless document ".repeat(20)
        );
        let encoded = base64::engine::general_purpose::STANDARD.encode(&geojson);
        for (command, params) in [
            ("layer.addDataText", json!({"fileName":"Text.geojson","text":geojson})),
            ("layer.addDataBytes", json!({"fileName":"Bytes.geojson","data":encoded})),
        ] {
            live.run(command, &params).unwrap();
            let (bytes, checkpoint) = entry();
            assert!(!checkpoint, "{}", String::from_utf8_lossy(&bytes));
            replay.step(&mut restored, &bytes).unwrap_or_else(|e| panic!("{}", e.reason));
        }
        assert_eq!(restored.map().layers.len(), 2);
        live.run("layer.copy", &json!({"layer":"Text"})).unwrap();
        live.run("layer.paste", &Value::Null).unwrap();
        let (bytes, checkpoint) = entry();
        assert!(checkpoint);
        assert!(replay.step(&mut restored, &bytes).err().unwrap().reason.contains("copied"));
        assert_eq!(restored.map().layers.len(), 2);
        // A symbology pasted takes the symbology copied at the time, as a layer pasted does.
        live.run("layer.copySymbology", &json!({"layer":"Text"})).unwrap();
        live.run("layer.pasteSymbology", &json!({"layer":"Bytes"})).unwrap();
        let (bytes, checkpoint) = entry();
        assert!(checkpoint);
        assert!(replay.step(&mut restored, &bytes).err().unwrap().reason.contains("copied"));
    }

    #[test]
    fn inline_kml_with_credentials_never_reaches_the_journal() {
        use base64::Engine as _;
        let mut session = Session::new(Project::default());
        let captured = Arc::new(Mutex::new(None));
        let out = captured.clone();
        session.on_journal = Some(Box::new(move |_, event| *out.lock().unwrap() = Some(event)));
        for (field, encoded, expected) in
            [("description", false, false), ("password", false, true), ("passw&#111;rd", false, true), ("passw&#111;rd", true, true)]
        {
            let text = format!(
                r#"<kml><Placemark><name>Survey</name><ExtendedData>
                <Data name="{field}"><value>synthetic-kml-fixture</value></Data></ExtendedData>
                <description>A sample point for the journal replay test.</description>
                <Point><coordinates>1,2</coordinates></Point></Placemark></kml>"#
            );
            let outcome = if encoded {
                let data = base64::engine::general_purpose::STANDARD.encode(&text);
                session.run("layer.addDataBytes", &json!({"fileName":"Survey.kml","data":data}))
            } else {
                session.run("layer.addDataText", &json!({"fileName":"Survey.kml","text":text}))
            };
            outcome.unwrap();
            let Recorded::Entry { bytes, checkpoint, .. } = captured.lock().unwrap().take().unwrap() else { panic!("no entry") };
            let record: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(checkpoint, expected, "{field}, base64={encoded}: {}", record["stop"]);
            if expected {
                assert_eq!(record["stop"], "Credential");
                assert!(record["parameters"].is_null());
                assert!(!String::from_utf8_lossy(&bytes).contains("synthetic-kml-fixture"));
            } else {
                assert!(record["stop"].is_null());
                assert_eq!(record["parameters"]["text"], text);
            }
        }
    }

    #[test]
    fn a_raster_upload_with_a_changed_default_style_requests_a_copy() {
        use base64::Engine as _;
        let mut live = Session::new(Project::default());
        let mut restored = Session::new(live.project.clone());
        let mut replay = Replay::new(live.state(), &restored);
        let captured = Arc::new(Mutex::new(None));
        let out = captured.clone();
        live.on_journal = Some(Box::new(move |_, event| *out.lock().unwrap() = Some(event)));
        let grid = "ncols 2\nnrows 2\nxllcorner 10\nyllcorner 45\ncellsize 0.1\n28 30\n46 3\n";
        let data = base64::engine::general_purpose::STANDARD.encode(grid);
        let params = json!({"fileName":"Elevation.asc","data":data});
        live.run("layer.addDataBytes", &params).unwrap();
        let Recorded::Entry { bytes, checkpoint: false, .. } = captured.lock().unwrap().take().unwrap() else {
            panic!("expected a replayable raster with the built-in style");
        };
        replay.step(&mut restored, &bytes).unwrap_or_else(|e| panic!("{}", e.reason));
        live.run("raster.setDefaultStyle", &json!({"ramp":"viridis","resampling":"bilinear"})).unwrap();
        live.run("layer.addDataBytes", &params).unwrap();
        let Recorded::Entry { bytes, checkpoint: true, .. } = captured.lock().unwrap().take().unwrap() else {
            panic!("expected a checkpoint for the changed style");
        };
        assert_eq!(replay.step(&mut restored, &bytes).err().unwrap().reason, "it used your default raster style");
        assert_eq!(restored.map().layers.len(), 1);
    }

    /// Replaying can't go back to a checkpoint, so a script that restored one gets a fresh
    /// recovery copy, as the command by itself does (#4884).
    #[test]
    fn a_script_that_restores_a_checkpoint_takes_a_recovery_copy() {
        let mut live = Session::new(Project::default());
        live.run("project.checkpoint", &json!({"name": "a"})).unwrap();
        let captured = Arc::new(Mutex::new(None));
        let out = captured.clone();
        live.on_journal = Some(Box::new(move |_, event| *out.lock().unwrap() = Some(event)));
        let script = "layout.new\nproject.restore {\"name\": \"a\"}\nproject.rename {\"name\": \"after\"}";
        live.run("script.run", &json!({"script": script})).unwrap();
        let Recorded::Entry { checkpoint, .. } = captured.lock().unwrap().take().unwrap() else { panic!("no entry") };
        assert!(checkpoint);
        // What comes after, without a restore, takes none for it.
        live.run("project.rename", &json!({"name": "later"})).unwrap();
        let Recorded::Entry { checkpoint, .. } = captured.lock().unwrap().take().unwrap() else { panic!("no entry") };
        assert!(!checkpoint);
    }

    /// Taking and deleting a checkpoint don't change the project, so the recovery journal has neither,
    /// and the edit after them is replayed (#6077).
    #[test]
    fn a_deleted_checkpoint_leaves_the_recovery_of_later_edits() {
        let mut live = Session::new(Project::default());
        let base = live.state();
        let captured = Arc::new(Mutex::new(Vec::new()));
        let out = captured.clone();
        live.on_journal = Some(Box::new(move |_, event| out.lock().unwrap().push(event)));
        live.run("project.checkpoint", &json!({"name": "a"})).unwrap();
        live.run("project.deleteCheckpoint", &json!({"name": "a"})).unwrap();
        live.run("project.rename", &json!({"name": "later"})).unwrap();
        let recorded = std::mem::take(&mut *captured.lock().unwrap());
        let [Recorded::Entry { bytes, checkpoint: false, .. }] = &recorded[..] else {
            panic!("expected the rename alone, got {} events", recorded.len());
        };
        let mut restored = Session::new(Project::default());
        Replay::new(base, &restored).step(&mut restored, bytes).map_err(|e| e.reason).unwrap();
        assert_eq!(restored.project.name, "later");
    }

    /// Replaying a checkpoint restore is refused both at top level and if reached during replay
    /// inside another command (#4884).
    #[test]
    fn replaying_a_script_that_restores_a_checkpoint_is_refused() {
        let mut live = Session::new(Project::default());
        let base = live.state();
        live.run("project.checkpoint", &json!({"name": "a"})).unwrap();
        let captured = Arc::new(Mutex::new(None));
        let out = captured.clone();
        live.on_journal = Some(Box::new(move |_, event| *out.lock().unwrap() = Some(event)));
        live.run("project.restore", &json!({"name": "a"})).unwrap();
        let Recorded::Entry { bytes, checkpoint: true, .. } = captured.lock().unwrap().take().unwrap() else {
            panic!("expected a journal checkpoint for project.restore");
        };
        let mut restored = Session::new(Project::default());
        let mut replay = Replay::new(base, &restored);
        let err = replay.step(&mut restored, &bytes).unwrap_err();
        assert_eq!(err.reason, "it went back to a checkpoint, which isn't kept after RustGIS closes");
        // Even if a checkpoint with that name exists in the replay session, a nested restore while
        // `journal_replay` is active is refused too.
        restored.run("project.checkpoint", &json!({"name": "a"})).unwrap();
        restored.journal_replay = Some(Check { shape: Shape::of(&restored.project), inputs: None });
        let err = restored.run("project.restore", &json!({"name": "a"})).unwrap_err();
        restored.journal_replay = None;
        assert_eq!(err, "it went back to a checkpoint, which isn't kept after RustGIS closes");
    }

    #[test]
    fn adopting_recovery_preserves_loss_notices() {
        use rustgis_data::loss::LossCode;
        let mut recovered = Session::new(Project::default());
        let mut live = Session::new(Project::default());
        recovered.notify_loss(LossCode::DroppedValue, crate::notice_text::NoticeText::term("One value was dropped."));
        let original = recovered.notices.last().unwrap().clone();
        live.adopt_recovery(recovered).unwrap();
        let relayed = live.notices.last().unwrap();
        assert_eq!(relayed, &original);
        assert_eq!(relayed.loss(), Some(LossCode::DroppedValue));
    }

    #[test]
    fn checked_local_input_and_its_undo_redo_match_the_live_project() {
        let dir = std::env::temp_dir().join(format!("rustgis-replay-input-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sites.geojson");
        std::fs::write(&file, r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#).unwrap();
        let mut live = Session::new(Project::default());
        live.mark_unsaved();
        let captured = Arc::new(Mutex::new(Vec::new()));
        let out = captured.clone();
        live.on_journal = Some(Box::new(move |_, event| {
            if let Recorded::Entry { bytes, .. } = event {
                out.lock().unwrap().push(bytes);
            }
        }));
        live.log.set_on(false);
        let params = json!({"path":file});
        let ready = crate::cmd::reads::read_ahead(&mut live, "layer.addData", &params).unwrap();
        let read = ready.run(&rustgis_analysis::control::Control::new()).unwrap();
        crate::cmd::reads::read_land(&mut live, read).unwrap();
        live.run("edit.undo", &Value::Null).unwrap();
        live.run("edit.redo", &Value::Null).unwrap();
        let records = captured.lock().unwrap();
        let mut restored = Session::new(Project::default());
        let mut replay = Replay::new(0, &restored);
        assert_eq!(records.len(), 3);
        for record in records.iter() {
            replay.step(&mut restored, record).unwrap_or_else(|e| panic!("{}", e.reason));
        }
        assert_eq!(restored.map().layers[0].dataset.features, live.map().layers[0].dataset.features);

        std::fs::write(&file, b"changed").unwrap();
        let mut refused = Session::new(Project::default());
        let error = Replay::new(0, &refused).step(&mut refused, &records[0]).err().unwrap();
        assert!(error.reason.contains("has changed"));
        assert!(refused.map().layers.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
