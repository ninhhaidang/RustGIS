//! Model Designer: models drawn as graphs, in a view of their own beside the maps and layouts.
//!
//! A tool palette on the left (drag a tool onto the canvas, or click it), the canvas in the
//! middle (input layers, tools and outputs joined by wires drawn from an output port to an input
//! port; drag the background to pan, Ctrl+wheel or pinch to zoom), the selected node's settings on
//! the right and the messages of the last check or run below. The graph itself lives in the engine
//! (`rustgis_engine::model`), which validates, lays out and runs it: the canvas only edits a copy
//! and saves it with `model.save`.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Ui, Vec2, pos2, vec2};
use rustgis_engine::analysis::{ParamKind, ToolSpec};
use rustgis_engine::data::GeometryType;
use rustgis_engine::model::{self, IN, OUT, PortKind};
use rustgis_engine::project::{Model, ModelEdge, ModelGraph, ModelNode, ModelNodeKind};
use serde_json::{Value, json};

use crate::RustGisApp;
use crate::icons;
use crate::theme::{Tokens, regular, semibold};

/// A node's width on the canvas; its height depends on its ports ([`node_size`]).
const NODE_W: f32 = 168.0;
const HEADER: f32 = 42.0;
const PORT_ROW: f32 = 19.0;
const PORT_R: f32 = 5.5;
const PALETTE_W: f32 = 230.0;
const INSPECTOR_W: f32 = 270.0;
const LOG_H: f32 = 96.0;
const UNDO_LIMIT: usize = 100;

/// What the palette drags onto the canvas: an input, an output or a tool (by id).
#[derive(Clone, Debug, PartialEq)]
enum Add {
    Input,
    Output,
    Tool(&'static str),
}

/// How a node fared in the last run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    Done,
    Error,
}

/// A log line: plain, a success or an error.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LogKind {
    Info,
    Ok,
    Error,
}

/// A newly created input can reuse a deleted node's id and name. Only the
/// snapshots that saw the original layer disappear lose that binding.
struct CanvasEdit {
    graph: ModelGraph,
    missing: MissingInputs,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum RenamedInput {
    Automatic(u64),
    NeedsSelection,
    Selected(u64, u64),
}

#[derive(Clone, Default)]
struct MissingInputs {
    layers: HashSet<String>,
    tables: HashSet<String>,
    /// Automatically renamed inputs still need a choice if several maps offer the name.
    /// A reselected name confirms only this live map and layer.
    renamed: HashMap<String, RenamedInput>,
}

impl MissingInputs {
    /// A name change can carry an existing choice only along the same live layer.
    fn followed_layer(&self, node: &str, moved: Option<u64>) -> RenamedInput {
        let Some(id) = moved else { return RenamedInput::NeedsSelection };
        if self.layers.contains(node) {
            return RenamedInput::NeedsSelection;
        }
        match self.renamed.get(node) {
            None => RenamedInput::Automatic(id),
            Some(RenamedInput::Automatic(old) | RenamedInput::Selected(_, old)) if *old == id => RenamedInput::Automatic(id),
            _ => RenamedInput::NeedsSelection,
        }
    }

    fn forget(&mut self, id: &str) {
        self.layers.remove(id);
        self.tables.remove(id);
        self.renamed.remove(id);
    }

    fn remember_tables(&mut self, graph: &ModelGraph, removed: impl Fn(&str) -> bool) {
        for node in &graph.nodes {
            if node.kind == ModelNodeKind::Input && node.layer.as_deref().is_some_and(&removed) {
                self.tables.insert(node.id.clone());
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum InputRevision {
    SameInputs,
    EarlierChoice,
}

#[derive(Default)]
pub struct ModelDesigner {
    /// The view's tab is in the tab strip.
    pub open: bool,
    /// The view is shown (rather than a map or a layout).
    pub active: bool,
    /// The map and layout in view when Model Designer was shown: another one coming into view
    /// (a command, the ribbon) hides it.
    view_key: (u64, Option<u64>),
    /// The model's name in the name box.
    pub name: String,
    /// The project model the canvas was opened from or last saved as.
    pub saved_as: Option<String>,
    /// That model came in a file: its tools may not touch files (the engine checks).
    pub imported: bool,
    pub graph: ModelGraph,
    /// The graph as last opened or saved, to tell unsaved changes.
    saved: ModelGraph,
    /// All revisions opened or saved here are safe to revisit after project
    /// Undo. Only those with unchanged inputs can confirm a layer rename.
    saved_revisions: HashMap<u64, InputRevision>,
    /// Live names by layer identity at the previous refresh.
    layer_names: HashMap<u64, String>,
    /// Missing inputs still referenced by the canvas or its history. None means
    /// several identities disappeared, so a survivor cannot establish a binding.
    missing_inputs: HashMap<String, Option<u64>>,
    missing_nodes: MissingInputs,
    table_names: HashSet<String>,
    table_ids: HashSet<u32>,
    layer_revision: Option<u64>,
    pub selected: Option<String>,
    selected_edge: Option<usize>,
    /// Canvas offset (in graph units) and scale.
    pan: Vec2,
    zoom: f32,
    /// Fit the graph into the canvas on the next frame.
    fit: bool,
    /// The node whose output port a wire is being dragged from.
    wiring: Option<String>,
    undo: Vec<CanvasEdit>,
    redo: Vec<CanvasEdit>,
    pub search: String,
    pub log: Vec<(String, LogKind)>,
    pub status: HashMap<String, Status>,
    /// The graphs of the runs under way and waiting, in the order asked, with the project each
    /// was asked in, until each lands: another one on the canvas by then (edited, or another
    /// model opened) isn't marked with what it did, and one from another project leaves it be.
    running: std::collections::VecDeque<(u64, ModelGraph)>,
    /// The log shows Running… for a run still to land: another graph's landing may say how it
    /// ended in its place, but once a run's ending is shown it stays.
    waiting: bool,
    /// What to do once the user agrees to drop unsaved changes.
    confirm: Option<Pending>,
    /// Model files picked while another confirmation was up, imported after it is answered.
    queued_imports: std::collections::VecDeque<String>,
    /// The problems of the graph, kept until it or the project changes (the project's
    /// revision): checked every frame otherwise.
    problems: Option<(u64, ModelGraph, Vec<model::Problem>)>,
    /// `Session::project_starts` when the canvas was set up: another project drops it.
    project: u64,
}

/// An action waiting for "Discard unsaved changes?".
#[derive(Clone, Debug)]
enum Pending {
    New,
    Open(String),
    Import(String),
    Close,
}

impl ModelDesigner {
    /// Whether Model Designer is in view.
    pub fn shown(&self) -> bool {
        self.open && self.active
    }

    /// Whether a question about unsaved changes is up, or about to be drawn.
    pub fn asking(&self) -> bool {
        self.confirm.is_some()
    }

    /// Whether the canvas has changes not saved to the project.
    pub fn dirty(&self) -> bool {
        self.graph != self.saved || self.saved_as.as_deref().is_some_and(|s| s != self.name.trim())
    }

    /// Records the graph before an edit, for undo.
    fn edit(&mut self) {
        self.undo.push(CanvasEdit { graph: self.graph.clone(), missing: self.missing_nodes.clone() });
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.status.clear();
    }

    fn restore_edit(&mut self, edit: CanvasEdit) -> CanvasEdit {
        CanvasEdit {
            graph: std::mem::replace(&mut self.graph, edit.graph),
            missing: std::mem::replace(&mut self.missing_nodes, edit.missing),
        }
    }

    pub fn undo(&mut self) {
        if let Some(g) = self.undo.pop() {
            let previous = self.restore_edit(g);
            self.redo.push(previous);
            self.forget_missing();
        }
    }

    pub fn redo(&mut self) {
        if let Some(g) = self.redo.pop() {
            let previous = self.restore_edit(g);
            self.undo.push(previous);
            self.forget_missing();
        }
    }

    /// Drops a selection the graph no longer has.
    fn forget_missing(&mut self) {
        if self.selected.as_ref().is_some_and(|id| !self.graph.nodes.iter().any(|n| &n.id == id)) {
            self.selected = None;
        }
        if self.selected_edge.is_some_and(|i| i >= self.graph.edges.len()) {
            self.selected_edge = None;
        }
    }

    /// Starts a model on the canvas: empty, or a saved one.
    fn load(&mut self, name: &str, saved_as: Option<String>, graph: ModelGraph, imported: bool) {
        self.name = name.to_string();
        self.saved_as = saved_as;
        self.saved_revisions.clear();
        self.layer_names.clear();
        self.missing_inputs.clear();
        self.missing_nodes = MissingInputs::default();
        self.table_names.clear();
        self.table_ids.clear();
        self.layer_revision = None;
        self.imported = imported;
        self.saved = graph.clone();
        self.graph = graph;
        self.selected = None;
        self.selected_edge = None;
        self.undo.clear();
        self.redo.clear();
        self.status.clear();
        self.log.clear();
        self.wiring = None;
        self.fit = true;
    }

    /// Deletes the selected node (with its wires) or wire.
    pub fn delete_selected(&mut self) -> bool {
        if let Some(id) = self.selected.clone() {
            self.edit();
            self.missing_nodes.forget(&id);
            self.graph.nodes.retain(|n| n.id != id);
            self.graph.edges.retain(|e| e.from != id && e.to != id);
            self.selected = None;
            return true;
        }
        if let Some(i) = self.selected_edge.take().filter(|i| *i < self.graph.edges.len()) {
            self.edit();
            self.graph.edges.remove(i);
            return true;
        }
        false
    }

    /// Copies the selected node beside it (without its wires) and selects the copy.
    pub fn duplicate_selected(&mut self) -> bool {
        let Some(n) = self.selected.as_ref().and_then(|id| self.graph.nodes.iter().find(|n| &n.id == id)).cloned() else {
            return false;
        };
        self.edit();
        let id = model::new_id(&self.graph, prefix(n.kind));
        for missing in [&mut self.missing_nodes.layers, &mut self.missing_nodes.tables] {
            if missing.contains(&n.id) {
                missing.insert(id.clone());
            }
        }
        if let Some(binding) = self.missing_nodes.renamed.get(&n.id).copied() {
            self.missing_nodes.renamed.insert(id.clone(), binding);
        }
        let copy = ModelNode { id: id.clone(), x: n.x + 24.0, y: n.y + 24.0, ..n };
        self.graph.nodes.push(copy);
        self.selected = Some(id);
        true
    }

    /// Adds a node at `at` (graph units, its top-left corner), clear of the others.
    fn add(&mut self, what: &Add, at: Pos2) -> String {
        self.edit();
        let kind = match what {
            Add::Input => ModelNodeKind::Input,
            Add::Output => ModelNodeKind::Output,
            Add::Tool(_) => ModelNodeKind::Tool,
        };
        let id = model::new_id(&self.graph, prefix(kind));
        let mut node = ModelNode { id: id.clone(), kind, x: at.x, y: at.y, ..Default::default() };
        if let Add::Tool(t) = what {
            node.tool = Some(t.to_string());
            node.params = json!({});
        }
        // Pushed down until it doesn't cover another node.
        let size = node_size(&node);
        for _ in 0..200 {
            let r = Rect::from_min_size(pos2(node.x, node.y), size).expand(8.0);
            if !self.graph.nodes.iter().any(|n| node_rect(n).intersects(r)) {
                break;
            }
            node.y += 24.0;
        }
        self.graph.nodes.push(node);
        self.selected = Some(id.clone());
        self.selected_edge = None;
        id
    }

    /// Connects `from`'s output to `to`'s input port `port`, replacing what that port had (unless
    /// it takes several). Refused when it would make a loop.
    fn connect(&mut self, from: &str, to: &str, port: &str, many: bool) -> Result<(), &'static str> {
        if from == to {
            return Err("A node cannot connect to itself.");
        }
        let edge = ModelEdge { from: from.into(), from_port: OUT.into(), to: to.into(), to_port: port.into() };
        if self.graph.edges.contains(&edge) {
            return Ok(());
        }
        let mut g = self.graph.clone();
        if !many {
            g.edges.retain(|e| !(e.to == to && e.to_port == port));
        }
        g.edges.push(edge);
        if model::topological_order(&g).is_none() {
            return Err("That connection would create a loop.");
        }
        self.edit();
        self.graph = g;
        Ok(())
    }

    fn log(&mut self, text: impl Into<String>, kind: LogKind) {
        self.log.push((text.into(), kind));
        if self.log.len() > 200 {
            self.log.remove(0);
        }
    }
}

fn prefix(kind: ModelNodeKind) -> &'static str {
    match kind {
        ModelNodeKind::Input => "input",
        ModelNodeKind::Tool => "tool",
        ModelNodeKind::Output => "output",
    }
}

/// A node's size in graph units.
fn node_size(n: &ModelNode) -> Vec2 {
    match n.kind {
        ModelNodeKind::Tool => vec2(NODE_W, (HEADER + model::input_ports(n).len() as f32 * PORT_ROW + 8.0).max(60.0)),
        _ => vec2(NODE_W, 50.0),
    }
}

fn node_rect(n: &ModelNode) -> Rect {
    Rect::from_min_size(pos2(n.x, n.y), node_size(n))
}

/// Where a node's input port sits (graph units).
fn in_port_pos(n: &ModelNode, k: usize) -> Pos2 {
    match n.kind {
        ModelNodeKind::Tool => pos2(n.x, n.y + HEADER + k as f32 * PORT_ROW + PORT_ROW / 2.0),
        _ => pos2(n.x, n.y + node_size(n).y / 2.0),
    }
}

fn out_port_pos(n: &ModelNode) -> Pos2 {
    pos2(n.x + NODE_W, n.y + node_size(n).y / 2.0)
}

/// The colour of a kind of node: inputs blue, tools amber, outputs green (as models are
/// usually drawn).
fn kind_color(kind: ModelNodeKind, t: &Tokens) -> Color32 {
    match (kind, t.dark) {
        (ModelNodeKind::Input, false) => Color32::from_rgb(0x2F, 0x6F, 0xD6),
        (ModelNodeKind::Input, true) => Color32::from_rgb(0x6A, 0x9D, 0xF0),
        (ModelNodeKind::Tool, false) => Color32::from_rgb(0xC7, 0x8A, 0x10),
        (ModelNodeKind::Tool, true) => Color32::from_rgb(0xE6, 0xB0, 0x45),
        (ModelNodeKind::Output, false) => Color32::from_rgb(0x2E, 0x8B, 0x57),
        (ModelNodeKind::Output, true) => Color32::from_rgb(0x5C, 0xC0, 0x86),
    }
}

/// `ui.modelDesigner`: `{"name"?: model}` opens Model Designer (on that model); `{"close": true}`
/// closes it, asking first about unsaved changes.
pub fn command(app: &mut RustGisApp, p: &Value) -> Result<(), String> {
    if p.get("close").and_then(Value::as_bool) == Some(true) {
        if app.mb.open {
            request(app, Pending::Close);
        }
        return Ok(());
    }
    open(app, p.get("name").and_then(Value::as_str))
}

/// Opens Model Designer: on the model named (asking first if the canvas has unsaved changes), or
/// as it was left.
pub fn open(app: &mut RustGisApp, name: Option<&str>) -> Result<(), String> {
    forget_old_project(app);
    if let Some(n) = name {
        let Some(m) = app.session.project.models.iter().find(|m| m.name.eq_ignore_ascii_case(n)) else {
            return Err(crate::i18n::fmt("no model '{name}'", &[("name", n)]));
        };
        // A model that can't be shown is refused before the user is asked to discard changes.
        if m.graph.is_none() {
            model::checked_steps_to_graph_in(&app.session, &m.steps)?;
        }
        if app.mb.open && app.mb.dirty() && !app.mb.saved_as.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(n)) {
            app.mb.confirm = Some(Pending::Open(n.to_string()));
        } else if !(app.mb.open && app.mb.saved_as.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(n))) {
            load_saved(app, n)?;
        }
    } else if !app.mb.open {
        let name = untitled(app);
        app.mb.load(&name, None, ModelGraph::default(), false);
    }
    app.mb.open = true;
    show_view(app);
    Ok(())
}

/// Brings Model Designer into view.
fn show_view(app: &mut RustGisApp) {
    app.mb.active = true;
    app.mb.view_key = view_key(&app.session);
    app.ws.catalog_view = false;
}

/// A name no model has yet.
fn untitled(app: &RustGisApp) -> String {
    let models = &app.session.project.models;
    let mut name = "Model".to_string();
    let mut i = 1;
    while models.iter().any(|m| m.name.eq_ignore_ascii_case(&name)) && i < 10_000 {
        i += 1;
        name = format!("Model {i}");
    }
    name
}

/// Compare the same inputs the Designer would show on reopening, without
/// copying an existing graph or truncating a steps-only model.
fn saved_graph<'a>(session: &rustgis_engine::Session, saved: &'a Model) -> Result<Cow<'a, ModelGraph>, String> {
    match &saved.graph {
        Some(graph) => Ok(Cow::Borrowed(graph)),
        None => model::checked_steps_to_graph_in(session, &saved.steps).map(Cow::Owned),
    }
}

/// Loads a saved model only when its graph can be shown without truncating its steps.
fn load_saved(app: &mut RustGisApp, name: &str) -> Result<(), String> {
    let Some(m) = app.session.project.models.iter().find(|m| m.name.eq_ignore_ascii_case(name)) else {
        return Err(crate::i18n::fmt("no model '{name}'", &[("name", name)]));
    };
    let graph = saved_graph(&app.session, m)?.into_owned();
    let imported = !app.session.item_trusted("model", &m.name);
    let n = m.name.clone();
    app.mb.load(&n, Some(n.clone()), graph, imported);
    app.mb.saved_revisions.insert(app.session.project.model_revision(&n), InputRevision::SameInputs);
    follow_layer_renames(app);
    Ok(())
}

/// A model edit can change an input without renaming any layer. Follow live
/// layer identities across project revisions, independently of canvas saves.
fn follow_layer_renames(app: &mut RustGisApp) {
    let mb = &mut app.mb;
    if mb.layer_revision == Some(app.session.revision) {
        return;
    }
    mb.layer_revision = Some(app.session.revision);
    let project = &app.session.project;
    let live = project.maps.iter().flat_map(|m| &m.layers).map(|l| (l.instance_id(), l.name.clone())).collect();
    // A table may disappear between the rename and the next designer frame.
    let tables = project.tables.iter().map(|t| t.name.to_ascii_lowercase()).collect();
    let prior_ids = std::mem::replace(&mut mb.table_ids, project.tables.iter().map(|t| t.id).collect());
    let prior_tables = std::mem::replace(&mut mb.table_names, tables);
    // A table-only revision can leave a layer with the same name. Remember
    // the affected choices before discarding the old table lookup.
    if !prior_tables.is_subset(&mb.table_names) || !prior_ids.is_subset(&mb.table_ids) {
        let removed = |name: &str| {
            let name = name.trim();
            let key = name.to_ascii_lowercase();
            (prior_tables.contains(&key) && !mb.table_names.contains(&key))
                || name.parse::<u32>().is_ok_and(|id| prior_ids.contains(&id) && !mb.table_ids.contains(&id))
        };
        mb.missing_nodes.remember_tables(&mb.graph, removed);
        for edit in mb.undo.iter_mut().chain(&mut mb.redo) {
            edit.missing.remember_tables(&edit.graph, removed);
        }
    }
    if mb.layer_names == live {
        return;
    }
    let mut previous = std::mem::replace(&mut mb.layer_names, live);
    // Count returning identities before adding them to the rename baseline.
    // Even a return under the same name clears the missing marker on Undo.
    let restored = mb
        .layer_names
        .iter()
        .filter(|(id, _)| !previous.contains_key(id))
        .map(|(_, name)| name.to_ascii_lowercase())
        .collect::<HashSet<_>>();
    let mut missing = std::mem::take(&mut mb.missing_inputs);
    // A project Undo can bring a known identity back under an earlier name.
    missing.retain(|name, id| {
        if let Some(id) = *id
            && mb.layer_names.contains_key(&id)
        {
            previous.insert(id, name.clone());
            return false;
        }
        true
    });
    let name_counts = |layers: &HashMap<u64, String>| {
        let mut counts = HashMap::new();
        for name in layers.values() {
            *counts.entry(name.to_ascii_lowercase()).or_insert(0usize) += 1;
        }
        counts
    };
    let sources = name_counts(&previous);
    let counts = name_counts(&mb.layer_names);
    let mut candidates = HashMap::new();
    let mut moved = HashMap::new();
    // An outside Save can look exactly like a rename in two snapshots.
    // Only follow the engine's edits to the graph this canvas opened or saved.
    let current = mb
        .saved_as
        .as_ref()
        .filter(|name| mb.saved_revisions.get(&project.model_revision(name)) == Some(&InputRevision::SameInputs))
        .and_then(|name| project.models.iter().find(|m| m.name.eq_ignore_ascii_case(name)))
        .and_then(|m| m.graph.as_ref());
    let mut vanished = HashSet::new();
    let mut ambiguous = HashSet::new();
    for (&id, old) in &previous {
        match mb.layer_names.get(&id) {
            Some(new) if !old.eq_ignore_ascii_case(new) => {
                let old = old.to_ascii_lowercase();
                // Only a namesake on the renamed layer's own map already hid the table.
                let collision = counts.get(&new.to_ascii_lowercase()).is_some_and(|&n| n > 1)
                    && project.maps.iter().any(|m| {
                        m.layers.iter().any(|l| l.instance_id() == id)
                            && m.layers.iter().any(|l| {
                                l.name.eq_ignore_ascii_case(new)
                                    && previous.get(&l.instance_id()).is_some_and(|name| name.eq_ignore_ascii_case(new))
                            })
                    });
                ambiguous.extend(model::table_conflicts_on_rename(project, &old, new, collision).map(str::to_ascii_lowercase));
                if sources.get(&old) == Some(&1) {
                    moved.insert(old.clone(), id);
                }
                candidates.entry(old).or_insert_with(Vec::new).push(new.clone());
            }
            None => {
                // A surviving namesake is not evidence that an input belonged to
                // it. Remember the disappeared identity even when the name lives on.
                // If several vanished, never choose one by iteration order.
                vanished.insert(old.to_ascii_lowercase());
                missing.entry(old.to_ascii_lowercase()).and_modify(|slot| *slot = None).or_insert(Some(id));
            }
            Some(_) => {}
        }
    }
    if !vanished.is_empty() || !candidates.is_empty() || !restored.is_empty() {
        // A canvas-only choice has no saved graph to disambiguate it. Both
        // snapshots must identify a single layer, even if a map disappeared.
        let mut changes = HashMap::new();
        let was_table = |name: &str| prior_tables.contains(name) || name.trim().parse::<u32>().is_ok_and(|id| prior_ids.contains(&id));
        for (old, names) in &candidates {
            if was_table(old) {
                ambiguous.insert(old.clone());
            }
            if let [new] = names.as_slice()
                && sources.get(old) == Some(&1)
                && !counts.contains_key(old)
                && counts.get(&new.to_ascii_lowercase()) == Some(&1)
                && !ambiguous.contains(old)
            {
                changes.insert(old.clone(), new);
            }
        }
        // Warn once when a layer takes or leaves an unresolved table name.
        let mut affected_names = restored.clone();
        for (old, names) in &candidates {
            affected_names.insert(old.clone());
            affected_names.extend(names.iter().map(|name| name.to_ascii_lowercase()));
        }
        ambiguous.extend(apply_input_renames(mb, current, &affected_names, &changes, &vanished, &missing, &moved));
        if !ambiguous.is_empty() {
            // Count a name once across the canvas and its history.
            let mut affected = [&mb.graph]
                .into_iter()
                .chain(mb.undo.iter().chain(&mb.redo).map(|edit| &edit.graph))
                .flat_map(|g| &g.nodes)
                .filter(|n| n.kind == ModelNodeKind::Input)
                .filter_map(|n| n.layer.as_deref())
                .map(str::trim)
                .filter(|name| ambiguous.remove(&name.to_ascii_lowercase()));
            if let Some(name) = affected.next() {
                let count = 1 + affected.count();
                let warning = if count == 1 {
                    crate::i18n::fmt(
                        "Check model input '{name}' before running. A rename may hide or expose a standalone table.",
                        &[("name", name)],
                    )
                } else {
                    crate::i18n::fmt(
                        "Check {count} model input names including '{name}'. Renames may hide or expose standalone tables.",
                        &[("count", &count.to_string()), ("name", name)],
                    )
                };
                mb.log(warning.clone(), LogKind::Info);
                app.session.notify(warning, false);
            }
        }
    }

    // Bound missing bindings by the names still in the editor, even across saves.
    if !missing.is_empty() {
        for graph in [&mb.saved, &mb.graph].into_iter().chain(mb.undo.iter().chain(&mb.redo).map(|edit| &edit.graph)) {
            for node in &graph.nodes {
                if node.kind == ModelNodeKind::Input
                    && let Some(layer) = &node.layer
                    && let Some((name, id)) = missing.remove_entry(&layer.trim().to_ascii_lowercase())
                {
                    mb.missing_inputs.insert(name, id);
                }
            }
        }
    }
}

/// The saved graph can settle an ambiguous rename only for its own input.
/// A rename preserves node order and ids. Ignore pairs that no longer line up.
fn apply_input_renames(
    mb: &mut ModelDesigner,
    current: Option<&ModelGraph>,
    affected_names: &HashSet<String>,
    changes: &HashMap<String, &String>,
    vanished: &HashSet<String>,
    missing: &HashMap<String, Option<u64>>,
    moved: &HashMap<String, u64>,
) -> HashSet<String> {
    let mut confirmed = HashMap::new();
    if let Some(current) = current {
        // Only changes in the stored graph advance the clean baseline. A
        // canvas-only rename (including a model loaded from steps) needs Save.
        let baseline = mb.saved.nodes.iter_mut().filter(|n| n.kind == ModelNodeKind::Input);
        for (saved, node) in baseline.zip(current.nodes.iter().filter(|n| n.kind == ModelNodeKind::Input)) {
            if saved.id == node.id
                && let (Some(old), Some(new)) = (&saved.layer, &node.layer)
            {
                let same = old.trim().eq_ignore_ascii_case(new.trim());
                confirmed.insert(saved.id.clone(), (old.trim().to_owned(), (!same).then_some(new)));
                if !same {
                    saved.layer = Some(new.clone());
                }
            }
        }
    }
    let mut retained_tables = HashSet::new();
    let mut rewrite = |graph: &mut ModelGraph, lost: &mut MissingInputs, history: bool| {
        let mut changed = false;
        for node in &mut graph.nodes {
            if node.kind != ModelNodeKind::Input {
                continue;
            }
            let Some(layer) = &mut node.layer else { continue };
            let key = layer.trim().to_ascii_lowercase();
            if !missing.contains_key(&key) {
                lost.layers.remove(&node.id);
            }
            // A confirmed map replacement applies to edits that still had
            // this binding at the last refresh, even though its id just vanished.
            let new = match confirmed.get(&node.id) {
                _ if history && lost.layers.contains(&node.id) => None,
                // A table may have disappeared before the engine followed a layer
                // through its old name. Only an actual saved change settles that case.
                Some((old, Some(new))) if old.eq_ignore_ascii_case(layer.trim()) => Some(*new),
                _ if lost.tables.contains(&node.id) => {
                    if affected_names.contains(&key) {
                        retained_tables.insert(key);
                    }
                    continue;
                }
                Some((old, _)) if old.eq_ignore_ascii_case(layer.trim()) => None,
                _ if vanished.contains(&key) || lost.layers.contains(&node.id) => None,
                _ => changes.get(&key).copied(),
            };
            if let Some(new) = new {
                // The saved name can follow a rename even when the original
                // layer disappeared before the next frame. Require a new pick.
                let moved_id =
                    moved.get(&key).copied().filter(|id| mb.layer_names.get(id).is_some_and(|name| name.eq_ignore_ascii_case(new)));
                let binding = lost.followed_layer(&node.id, moved_id);
                lost.forget(&node.id);
                lost.renamed.insert(node.id.clone(), binding);
                layer.clone_from(new);
                changed = true;
            } else if vanished.contains(&key) {
                lost.layers.insert(node.id.clone());
            }
        }
        changed
    };
    if rewrite(&mut mb.graph, &mut mb.missing_nodes, false) {
        // Only changing the live inputs invalidates the previous run's node statuses.
        mb.status.clear();
    }
    for edit in mb.undo.iter_mut().chain(&mut mb.redo) {
        rewrite(&mut edit.graph, &mut edit.missing, true);
    }
    retained_tables
}

fn input_choices(graph: &ModelGraph) -> impl Iterator<Item = (&str, Option<&str>)> {
    graph.nodes.iter().filter(|n| n.kind == ModelNodeKind::Input).map(|n| (n.id.as_str(), n.layer.as_deref()))
}

/// Saves the canvas as a project model.
fn save(app: &mut RustGisApp) -> bool {
    follow_layer_renames(app);
    if let Some(saved) = &app.mb.saved_as
        && !app.mb.saved_revisions.contains_key(&app.session.project.model_revision(saved))
        && let Some(model) = app.session.project.models.iter().find(|m| m.name.eq_ignore_ascii_case(saved))
    {
        let warning = match saved_graph(&app.session, model) {
            Ok(graph) if input_choices(&graph).eq(input_choices(&app.mb.graph)) => None,
            Ok(_) => Some(crate::i18n::fmt(
                "Saved inputs changed outside this canvas. Close and reopen '{name}' to review them before saving.",
                &[("name", saved)],
            )),
            Err(error) => Some(error),
        };
        if let Some(warning) = warning {
            app.mb.log(warning.clone(), LogKind::Error);
            app.session.notify(warning, true);
            return false;
        }
    }
    let name = app.mb.name.trim().to_string();
    let name = if name.is_empty() { untitled(app) } else { name };
    let mut p = json!({"name": app.mb.saved_as.clone().unwrap_or_else(|| name.clone()), "graph": app.mb.graph});
    if app.mb.saved_as.as_deref().is_some_and(|s| s != name) {
        p["rename"] = json!(name);
    }
    // A model that came in a file stays one: saving it doesn't let its tools touch files.
    p["imported"] = json!(app.mb.imported);
    match app.run("model.save", p) {
        Ok(v) => {
            let saved = v["model"].as_str().unwrap_or(&name).to_string();
            app.mb.name = saved.clone();
            if app.mb.saved_as.as_ref().is_none_or(|old| !old.eq_ignore_ascii_case(&saved)) {
                app.mb.saved_revisions.clear();
            } else if !input_choices(&app.mb.saved).eq(input_choices(&app.mb.graph)) {
                for revision in app.mb.saved_revisions.values_mut() {
                    *revision = InputRevision::EarlierChoice;
                }
            }
            // Project history and canvas edits have different limits. A new
            // branch after Undo also drops revisions that are no longer reachable.
            if !app.mb.saved_revisions.is_empty() {
                app.mb.saved_revisions = app
                    .session
                    .model_history_revisions(&saved)
                    .filter_map(|id| app.mb.saved_revisions.get(&id).map(|&kind| (id, kind)))
                    .collect();
            }
            app.mb.saved_revisions.insert(app.session.project.model_revision(&saved), InputRevision::SameInputs);
            app.mb.saved_as = Some(saved.clone());
            app.mb.saved = app.mb.graph.clone();
            follow_layer_renames(app);
            app.mb.log(crate::i18n::fmt("Saved {name}.", &[("name", &saved)]), LogKind::Ok);
            true
        }
        Err(e) => {
            app.mb.log(e, LogKind::Error);
            false
        }
    }
}

/// Copies the canvas as script lines (`model.script`), saying why when it can't.
fn copy_as_script(app: &mut RustGisApp, ctx: &egui::Context) {
    // Refused here too: the canvas graph of a model from a file would pass as the user's own.
    if app.mb.imported {
        app.mb.log(tl!("A model from a file can't become a script.").to_string(), LogKind::Error);
        return;
    }
    // No name: the engine would take an unsaved canvas for a file's model of the same name.
    match app.run("model.script", json!({"graph": app.mb.graph})) {
        Ok(v) => {
            ctx.copy_text(v["text"].as_str().unwrap_or_default().to_string());
            app.mb.log(tl!("Copied the script."), LogKind::Ok);
        }
        Err(e) => app.mb.log(e, LogKind::Error),
    }
}

fn shared_layer_name(project: &rustgis_engine::project::Project, name: &str) -> bool {
    project.maps.len() > 1 && project.maps.iter().filter(|m| m.layer_by_name(name).is_some()).nth(1).is_some()
}

/// A renamed input must still identify exactly one layer on the active map
/// when Run is requested, when queued work starts and when results land.
pub(crate) fn selected_layer(app: &RustGisApp, name: &str) -> Option<(u64, u64)> {
    let map = app.session.map();
    let mut matches = map.layers.iter().filter(|l| l.name.eq_ignore_ascii_case(name));
    let layer = matches.next()?;
    matches.next().is_none().then(|| (map.instance_id(), layer.instance_id()))
}

/// The picker stores just a name, so clicking a namesake cannot distinguish
/// the table from a layer, or two layers on the active map.
fn input_recovery(app: &RustGisApp, name: &str, renamed: bool) -> String {
    let args = &[("name", name)];
    if rustgis_engine::project::find_table(&app.session.project.tables, name).is_some() {
        crate::i18n::fmt(
            "A standalone table also uses '{name}'. Choose a different input or give the layer a unique name and select it again.",
            args,
        )
    } else if renamed && selected_layer(app, name).is_some() && shared_layer_name(&app.session.project, name) {
        crate::i18n::fmt("Several maps have a layer named '{name}'. Select the input layer again on the intended map before running.", args)
    } else if renamed && selected_layer(app, name).is_some() {
        crate::i18n::fmt("The selected layer changed. Select '{name}' again on the intended map before running.", args)
    } else {
        crate::i18n::fmt(
            "Cannot identify a unique layer named '{name}'. Choose a different input or give the intended layer a unique name.",
            args,
        )
    }
}

/// Runs the model on the canvas: on the desktop its tools on a thread of their own ([`readjob`]),
/// the status bar showing it and Cancel; [`landed`] puts what it did in the canvas once it lands.
fn run_model(app: &mut RustGisApp) {
    app.mb.status.clear();
    app.mb.log.clear();
    #[cfg(not(target_arch = "wasm32"))]
    let mut inputs = Vec::new();
    // The saved name can be correct even when another map has since taken it.
    for node in &app.mb.graph.nodes {
        let Some(binding) = app.mb.missing_nodes.renamed.get(&node.id) else { continue };
        let Some(name) = node.layer.as_deref().map(str::trim) else { continue };
        let selected = selected_layer(app, name);
        let changed = match binding {
            RenamedInput::Selected(map, layer) => selected != Some((*map, *layer)),
            RenamedInput::NeedsSelection => true,
            RenamedInput::Automatic(id) => {
                selected.map(|(_, layer)| layer) != Some(*id)
                    || app.mb.missing_nodes.layers.contains(&node.id)
                    || shared_layer_name(&app.session.project, name)
            }
        };
        if changed {
            let warning = input_recovery(app, name, true);
            app.mb.log(warning.clone(), LogKind::Error);
            app.session.notify(warning, true);
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some((_, layer)) = selected {
            inputs.push((name.to_owned(), layer));
        }
    }
    let mut p = json!({"name": app.mb.name.trim(), "graph": app.mb.graph});
    // A model from a file runs as saved, so the engine holds its tools to it.
    if app.mb.imported
        && let Some(saved) = app.mb.saved_as.clone()
    {
        if app.mb.graph != app.mb.saved && !save(app) {
            return;
        }
        p = json!({"name": saved});
    }
    app.mb.running.push_back((app.session.project_starts, app.mb.graph.clone()));
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = crate::readjob::run_designer(app, p, landed, inputs);
        // Not landed yet: it says so until it does.
        if app.mb.log.is_empty() {
            app.mb.waiting = true;
            app.mb.log(tl!("Running…").to_string(), LogKind::Info);
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let r = app.run("model.run", p);
        landed(app, crate::Landed::Ran(r));
    }
}

/// Whether `a` and `b` run alike: the same nodes and edges, wherever the nodes sit on the canvas
/// (a node moved while its run is under way still gets its marks).
fn same_run(a: &ModelGraph, b: &ModelGraph) -> bool {
    let placed = |g: &ModelGraph| {
        let mut g = g.clone();
        for n in &mut g.nodes {
            (n.x, n.y) = (0.0, 0.0);
        }
        g
    };
    placed(a) == placed(b)
}

/// A model's run in the canvas: node statuses and messages from the engine's report, when it ran
/// on the graph still there; why it didn't run, when it didn't.
fn landed(app: &mut RustGisApp, landed: crate::Landed) {
    let Some((project, graph)) = app.mb.running.pop_front() else { return };
    // Asked in a project closed since: this canvas isn't the one it ran from.
    if project != app.session.project_starts {
        return;
    }
    let same = same_run(&graph, &app.mb.graph);
    // Another graph's run leaves the canvas as it is while a run of it is still to land (its
    // Running… stays), or once a run's ending is shown there.
    if !same && (!app.mb.running.is_empty() || !app.mb.waiting) {
        return;
    }
    app.mb.waiting = false;
    app.mb.status.clear();
    app.mb.log.clear();
    let res = match landed {
        crate::Landed::Ran(res) => res,
        crate::Landed::NotRun(why) => {
            app.mb.log(
                crate::diagnosticlog::lead_code(&why, |why| crate::i18n::fmt_raw("Run failed: {error}", &[("error", why)])),
                LogKind::Error,
            );
            return;
        }
    };
    // Its report, when the run made one (one refused before it ran, a model removed meanwhile,
    // leaves the last run's); and only on the graph it ran: for another, only how it ended.
    let report = app.session.model_run.clone().filter(|r| same && (res.is_ok() || r.error.as_ref() == res.as_ref().err()));
    let report = report.unwrap_or_default();
    let titles: HashMap<String, String> = app.mb.graph.nodes.iter().map(|n| (n.id.clone(), model::title(n))).collect();
    for n in &report.nodes {
        let title = titles.get(&n.node).cloned().unwrap_or_default();
        match n.status {
            "error" => {
                app.mb.status.insert(n.node.clone(), Status::Error);
            }
            _ => {
                app.mb.status.insert(n.node.clone(), Status::Done);
                let tool = app.mb.graph.nodes.iter().any(|m| m.id == n.node && m.kind == ModelNodeKind::Tool);
                if tool {
                    let line = match &n.layer {
                        Some(l) => crate::i18n::fmt("{tool} made {layer}", &[("tool", &title), ("layer", l)]),
                        None => crate::i18n::fmt("{tool} ran", &[("tool", &title)]),
                    };
                    app.mb.log(line, LogKind::Info);
                }
            }
        }
    }
    match res {
        Ok(v) => {
            let outputs: Vec<String> =
                v["outputs"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
            let line = if outputs.is_empty() {
                tl!("Run finished.").to_string()
            } else {
                crate::i18n::fmt("Run finished. Layers kept: {names}.", &[("names", &outputs.join(", "))])
            };
            app.mb.log(line, LogKind::Ok);
        }
        Err(e) => app
            .mb
            .log(crate::diagnosticlog::lead_code(&e, |e| crate::i18n::fmt_raw("Run failed: {error}", &[("error", e)])), LogKind::Error),
    }
    app.map.invalidate();
}

/// The model's file: downloaded in the browser, else saved where the user picks.
fn export(app: &mut RustGisApp) {
    match app.run("model.export", json!({"name": app.mb.name.trim(), "graph": app.mb.graph})) {
        Ok(v) => {
            let name = v["fileName"].as_str().unwrap_or("model.model.json").to_string();
            let bytes = v["text"].as_str().unwrap_or("").as_bytes().to_vec();
            if app.services.download.is_some() {
                app.download_bytes(&name, bytes);
            } else {
                let _ = app.ask_save(&name, &["json"], tl!("RustGIS model"), move |app, picked| {
                    let Some(path) = picked else { return Ok(Value::Null) };
                    if let Err(e) = rustgis_engine::data::io::write_atomic(std::path::Path::new(&path), &bytes) {
                        app.mb.log(e.to_string(), LogKind::Error);
                    } else {
                        app.mb.log(crate::i18n::fmt("Exported to {path}.", &[("path", &path)]), LogKind::Ok);
                    }
                    Ok(Value::Null)
                });
            }
        }
        Err(e) => app.mb.log(e, LogKind::Error),
    }
}

/// Extensions accepted when importing a model file on desktop and in the browser.
pub(crate) const MODEL_EXTS: &[&str] = &["json", "rgistool"];

/// Imports a model file (`*.model.json`, or a web tool) and opens it.
pub(crate) fn import(app: &mut RustGisApp) {
    if let Some(open) = &app.services.open_async {
        app.ui.pending_open = Some("model.import");
        if let Some(snapshot) = &app.services.open_options {
            snapshot(&app.ui);
        }
        open("item");
    } else if let Some(path) = crate::dialogs::pick_open(MODEL_EXTS, tl!("RustGIS model")) {
        import_path(app, &path);
    }
}

/// Imports the model file at `path`, asking first if the canvas has changes made meanwhile.
pub(crate) fn import_path(app: &mut RustGisApp, path: &str) {
    // A project picker and then a model picker can land in one frame: the canvas's project may
    // still be the old one, which `follow_view` would then reset and close again.
    forget_old_project(app);
    if app.mb.confirm.is_some() {
        app.mb.queued_imports.push_back(path.to_string());
        return;
    }
    // A hidden canvas would draw its discard prompt nowhere; bring it forward first.
    if app.mb.open && app.mb.dirty() {
        show_view(app);
    }
    request(app, Pending::Import(path.to_string()));
}

/// Imports the next model picked while a confirmation was up, once that confirmation is answered.
fn follow_queued_import(app: &mut RustGisApp) {
    while app.mb.confirm.is_none() {
        let Some(path) = app.mb.queued_imports.pop_front() else { break };
        import_path(app, &path);
    }
}

/// Imports the model file at `path` and opens it, logging a failure in Model Designer.
fn import_path_now(app: &mut RustGisApp, path: &str) {
    match app.run("model.import", json!({"path": path})) {
        Ok(v) => imported(app, &v),
        Err(e) => app.mb.log(e, LogKind::Error),
    }
}

/// Opens a model `model.import` just added.
pub fn imported(app: &mut RustGisApp, v: &Value) {
    if let Some(name) = v["model"].as_str() {
        if let Err(error) = load_saved(app, name) {
            app.session.notify(error, true);
            return;
        }
        app.mb.open = true;
        show_view(app);
    }
}

/// Does what waited for the user to agree to drop unsaved changes.
fn proceed(app: &mut RustGisApp, p: Pending) {
    match p {
        Pending::New => {
            let name = untitled(app);
            app.mb.load(&name, None, ModelGraph::default(), false);
        }
        Pending::Open(n) => {
            if let Err(error) = load_saved(app, &n) {
                app.session.notify(error, true);
            }
        }
        Pending::Import(path) => import_path_now(app, &path),
        Pending::Close => {
            app.mb.open = false;
            app.mb.active = false;
            app.mb.saved = app.mb.graph.clone();
        }
    }
}

fn request(app: &mut RustGisApp, p: Pending) {
    // A confirmation is drawn inside the designer: a closed canvas gets no prompt to show.
    // An import protects any dirty canvas, even one whose last node was deleted; the other
    // actions keep their existing empty-canvas rule.
    let asks = app.mb.dirty() && (!app.mb.graph.nodes.is_empty() || matches!(&p, Pending::Import(_)));
    if app.mb.open && asks {
        app.mb.confirm = Some(p);
    } else {
        proceed(app, p);
    }
}

/// Model Designer's keys, before the app's own: Delete (or Backspace) deletes the selection,
/// Ctrl+D duplicates the selected node, Ctrl+Z and Ctrl+Y undo and redo canvas edits. With the
/// layer list in use, Delete and Backspace are left for it; with the layout's window inside the
/// app in use, all of them are left for the layout.
pub fn shortcuts(app: &mut RustGisApp, ctx: &egui::Context) {
    if !app.mb.shown() || ctx.egui_wants_keyboard_input() {
        return;
    }
    let cmd = egui::Modifiers::COMMAND;
    // Each key by the pane it went down in ([`crate::inuse::take_keys`]): the wheel turned over
    // the canvas after it doesn't make the key the canvas's, on the same frame or while the key
    // is held. Nothing is deleted while a mouse button is down, as with the app's own Delete.
    let deletes = (app.mb.selected.is_some() || app.mb.selected_edge.is_some()) && !crate::inuse::down(app);
    let duplicates = app.mb.selected.is_some();
    #[derive(Clone, Copy, PartialEq)]
    enum Act {
        Undo,
        Redo,
        Delete,
        Duplicate,
    }
    let act = |k: &crate::inuse::KeyPress| {
        let shortcut = |m: egui::Modifiers, key: egui::Key| k.key == key && k.modifiers.matches_logically(m);
        // The layout's window inside the app keeps its keys.
        if k.pane == crate::inuse::Pane::Layout {
            None
        } else if shortcut(cmd, egui::Key::Z) {
            Some(Act::Undo)
        } else if shortcut(cmd, egui::Key::Y) {
            Some(Act::Redo)
        } else if deletes
            && k.pane != crate::inuse::Pane::Layers
            && matches!(k.key, egui::Key::Delete | egui::Key::Backspace)
            && k.modifiers.matches_logically(egui::Modifiers::NONE)
        {
            Some(Act::Delete)
        } else if duplicates && shortcut(cmd, egui::Key::D) {
            Some(Act::Duplicate)
        } else {
            None
        }
    };
    let keys = ctx.input_mut(|i| crate::inuse::take_keys(app, None, &mut i.events, |k| act(k).is_some()));
    // A held key's repeats act once a frame, and not at all on a frame its action was pressed.
    let mut acted: Vec<Act> = keys.iter().filter(|k| !k.repeat).filter_map(act).collect();
    for k in keys {
        let Some(a) = act(&k) else { continue };
        if k.repeat {
            if acted.contains(&a) {
                continue;
            }
            acted.push(a);
        }
        match a {
            Act::Undo => app.mb.undo(),
            Act::Redo => app.mb.redo(),
            Act::Delete => {
                app.mb.delete_selected();
            }
            Act::Duplicate => {
                app.mb.duplicate_selected();
            }
        }
    }
}

/// The view: toolbar, palette, canvas, inspector and messages.
pub fn show(app: &mut RustGisApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    let full = ui.available_rect_before_wrap();
    ui.painter().rect_filled(full, 0.0, t.pane);
    // A shell with its own interface puts a finger-sized Back to the map in the toolbar.
    let bar_h = if app.chrome.is_some() { crate::chrome::FINGER + 12.0 } else { 40.0 };
    let bar = Rect::from_min_size(full.min, vec2(full.width(), bar_h));
    let body = Rect::from_min_max(pos2(full.min.x, bar.max.y), full.max);
    let narrow = body.width() < 760.0;
    let palette_w = if narrow { 0.0 } else { PALETTE_W };
    let inspector_w = if narrow { 0.0 } else { INSPECTOR_W.min(body.width() * 0.35) };
    let palette = Rect::from_min_max(body.min, pos2(body.min.x + palette_w, body.max.y));
    let inspector = Rect::from_min_max(pos2(body.max.x - inspector_w, body.min.y), body.max);
    let middle = Rect::from_min_max(pos2(palette.max.x, body.min.y), pos2(inspector.min.x, body.max.y));
    let log = Rect::from_min_max(pos2(middle.min.x, middle.max.y - LOG_H), middle.max);
    let canvas = Rect::from_min_max(middle.min, pos2(middle.max.x, log.min.y));

    let fresh = matches!(&app.mb.problems, Some((rev, g, _)) if *rev == app.session.revision && *g == app.mb.graph);
    if !fresh {
        follow_layer_renames(app);
        let p = model::validate(&app.session, &app.mb.graph);
        app.mb.problems = Some((app.session.revision, app.mb.graph.clone(), p));
    }
    let problems = app.mb.problems.as_ref().map(|c| c.2.clone()).unwrap_or_default();
    toolbar(app, &mut ui.new_child(egui::UiBuilder::new().max_rect(bar.shrink2(vec2(10.0, 6.0)))), &t, &problems);
    let line = Stroke::new(1.0, t.border);
    ui.painter().line_segment([pos2(full.min.x, bar.max.y), pos2(full.max.x, bar.max.y)], line);
    if palette_w > 0.0 {
        ui.painter().line_segment([pos2(palette.max.x, palette.min.y), pos2(palette.max.x, palette.max.y)], line);
        palette_ui(app, &mut ui.new_child(egui::UiBuilder::new().max_rect(palette.shrink(10.0))), &t, canvas);
    }
    if inspector_w > 0.0 {
        ui.painter().line_segment([pos2(inspector.min.x, inspector.min.y), pos2(inspector.min.x, inspector.max.y)], line);
        inspector_ui(app, &mut ui.new_child(egui::UiBuilder::new().max_rect(inspector.shrink(10.0))), &t, &problems);
    }
    canvas_ui(app, ui, canvas, &t, &problems);
    ui.painter().line_segment([pos2(log.min.x, log.min.y), pos2(log.max.x, log.min.y)], line);
    log_ui(app, &mut ui.new_child(egui::UiBuilder::new().max_rect(log.shrink2(vec2(10.0, 6.0)))), &t, &problems);
    ui.allocate_rect(full, Sense::hover());
    confirm(app, ui.ctx());
}

fn toolbar(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, problems: &[model::Problem]) {
    // Close and the way back to the map stay in sight; the rest scrolls sideways where the view
    // is narrower than the toolbar.
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if crate::widgets::icon_button(ui, "close", tl!("Close Model Designer")).clicked() {
            request(app, Pending::Close);
        }
        // A shell with its own interface has a button of its own for this, first in the row.
        if app.chrome.is_none() && crate::widgets::icon_button(ui, "map", tl!("Back to the map")).clicked() {
            app.mb.active = false;
        }
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            // A shell with its own interface has no view tabs: the way back to the map comes first,
            // finger-sized; its map icon alone where its words would leave the rest of the toolbar
            // less room than one of its buttons, so they can still be scrolled into view.
            let words = crate::widgets::text_w(ui, tl!("Back to the map"), egui::TextStyle::Button.resolve(ui.style()));
            let narrow = ui.available_width() - words - 2.0 * ui.spacing().button_padding.x < 160.0;
            if app.chrome.is_some() && finger_back(ui, t, narrow).clicked() {
                app.mb.active = false;
                // Opened over a layout, the layout would show in its place. A close that fails is
                // said by `run`, as any command's failure is.
                if app.session.active_layout.is_some() {
                    let _ = app.run("layout.close", serde_json::Value::Null);
                }
            }
            crate::widgets::scrolling_row(ui, "model_toolbar", |ui| {
                let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                icons::paint(ui.painter(), r, "modelbuilder", t.icon, t.accent);
                ui.add(
                    egui::TextEdit::singleline(&mut app.mb.name).hint_text(tl!("Untitled model")).desired_width(170.0).font(semibold(13.0)),
                );
                if app.mb.dirty() {
                    ui.label(egui::RichText::new("●").color(t.amber)).on_hover_text(tl!("Unsaved changes"));
                }
                ui.separator();
                if ui.button(tl!("New")).on_hover_text(tl!("Start an empty model")).clicked() {
                    request(app, Pending::New);
                }
                let models: Vec<String> = app.session.project.models.iter().map(|m| m.name.clone()).collect();
                ui.add_enabled_ui(!models.is_empty(), |ui| {
                    crate::widgets::menu_button(ui, tl!("Open"), egui::PopupCloseBehavior::CloseOnClick, |ui| {
                        for m in &models {
                            if ui.button(m).clicked() {
                                if app.mb.saved_as.as_deref() != Some(m) {
                                    request(app, Pending::Open(m.clone()));
                                }
                                ui.close();
                            }
                        }
                    })
                    .on_hover_text(tl!("Open a model of this project"));
                });
                if ui.button(tl!("Save")).on_hover_text(tl!("Save the model in the project")).clicked() {
                    save(app);
                }
                ui.separator();
                let can_run = problems.is_empty();
                let run = ui.add_enabled(can_run, egui::Button::new(egui::RichText::new(format!("▶ {}", tl!("Run"))).strong()));
                let run = if can_run {
                    run.on_hover_text(tl!("Run the model"))
                } else {
                    run.on_disabled_hover_text(tl!("Fix the problems listed below first"))
                };
                if run.clicked() {
                    run_model(app);
                }
                ui.separator();
                if ui.button(tl!("Arrange")).on_hover_text(tl!("Lay the nodes out along the flow")).clicked()
                    && !app.mb.graph.nodes.is_empty()
                {
                    app.mb.edit();
                    model::layout(&mut app.mb.graph);
                    app.mb.fit = true;
                }
                if ui.button(tl!("Fit")).on_hover_text(tl!("Show the whole model")).clicked() {
                    app.mb.fit = true;
                }
                ui.add_enabled_ui(!app.mb.undo.is_empty(), |ui| {
                    if crate::widgets::icon_button(ui, "undo", tl!("Undo (Ctrl+Z)")).clicked() {
                        app.mb.undo();
                    }
                });
                ui.add_enabled_ui(!app.mb.redo.is_empty(), |ui| {
                    if crate::widgets::icon_button(ui, "redo", tl!("Redo (Ctrl+Y)")).clicked() {
                        app.mb.redo();
                    }
                });
                ui.separator();
                if ui.button(tl!("Import…")).on_hover_text(tl!("Open a model file (*.model.json)")).clicked() {
                    import(app);
                }
                ui.add_enabled_ui(!app.mb.graph.nodes.is_empty(), |ui| {
                    if ui.button(tl!("Export…")).on_hover_text(tl!("Save the model as a file (*.model.json)")).clicked() {
                        export(app);
                    }
                    if ui
                        .button(tl!("Copy Command"))
                        .on_hover_text(tl!("Copy a model.run command that runs this model, for the Script pane or Python"))
                        .clicked()
                    {
                        let name = serde_json::to_string(app.mb.name.trim()).unwrap_or_default();
                        // A model from a file runs by name, as saved, so the engine holds it to its rules.
                        let text = match (&app.mb.saved_as, app.mb.imported) {
                            (Some(saved), true) => format!("model.run {}", json!({"name": saved})),
                            _ => format!(
                                "model.run {{\"name\": {name}, \"graph\": {}}}",
                                serde_json::to_string(&app.mb.graph).unwrap_or_default()
                            ),
                        };
                        ui.ctx().copy_text(text);
                        app.mb.log(tl!("Copied the command."), LogKind::Ok);
                    }
                    if ui.button(tl!("Copy as Script")).on_hover_text(tl!("Copy the model as Script pane lines, one per tool")).clicked() {
                        copy_as_script(app, ui.ctx());
                    }
                });
            });
        });
    });
}

/// The phone's way back to the map, a finger tall: in words, or its map icon alone when `narrow`.
fn finger_back(ui: &mut Ui, t: &Tokens, narrow: bool) -> egui::Response {
    let label = tl!("Back to the map");
    if !narrow {
        return ui.add(egui::Button::new(label).min_size(vec2(0.0, crate::chrome::FINGER)));
    }
    let side = crate::chrome::FINGER;
    let (rect, resp) = ui.allocate_exact_size(vec2(side, side), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let fill = if resp.is_pointer_button_down_on() { t.pressed } else { t.input };
    ui.painter().rect_filled(rect.shrink(2.0), egui::CornerRadius::same(8), fill);
    icons::paint(ui.painter(), Rect::from_center_size(rect.center(), vec2(24.0, 24.0)), "map", t.icon, t.accent);
    resp.on_hover_text(label)
}

/// The tools, by toolbox, to drag onto the canvas (or click to add).
fn palette_ui(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, canvas: Rect) {
    crate::widgets::search_field(ui, &mut app.mb.search, tl!("Search tools"));
    ui.add_space(4.0);
    let mut add: Option<Add> = None;
    ui.horizontal(|ui| {
        for (what, label, tip) in [
            (Add::Input, tl!("+ Input"), tl!("A layer the model reads")),
            (Add::Output, tl!("+ Output"), tl!("A result the model keeps, under a name")),
        ] {
            let resp = ui.add(egui::Button::new(label).sense(Sense::click_and_drag()));
            // Outside the list, so a finger drags these at once: nothing here scrolls.
            drag_source(ui, resp.drag_started(), &what, label);
            if resp.on_hover_text(tip).clicked() {
                add = Some(what);
            }
        }
    });
    ui.add_space(4.0);
    ui.separator();
    let q = app.mb.search.trim().to_lowercase();
    let matches = |x: &ToolSpec| {
        q.is_empty()
            || x.name.to_lowercase().contains(&q)
            || tl!(x.name).to_lowercase().contains(&q)
            || x.id.to_lowercase().contains(&q)
            || x.toolbox.to_lowercase().contains(&q)
    };
    let mut groups: Vec<(String, bool, Vec<&'static ToolSpec>)> = Vec::new();
    let mut push = |group: String, open: bool, tool: &'static ToolSpec| match groups.iter_mut().find(|g| g.0 == group) {
        Some(g) => g.2.push(tool),
        None => groups.push((group, open, vec![tool])),
    };
    for tool in rustgis_engine::analysis::TOOLS.iter().filter(|x| matches(x)) {
        push(crate::i18n::location(tool.toolbox.split(" › ").next().unwrap_or(tool.toolbox)).to_string(), true, tool);
    }
    for tool in rustgis_engine::analysis::external_tools_of(rustgis_engine::plugins::tools::SOURCE).iter().filter(|x| matches(x)) {
        push(format!("{} › {}", tl!("Plugins"), tool.toolbox.rsplit(" › ").next().unwrap_or(tool.toolbox)), true, tool);
    }
    let external = crate::panes::geolibre_tools();
    for (k, tool) in external.iter().filter(|x| matches(x)).enumerate() {
        // A thousand tools: by category, closed until opened, and only the first matches.
        if !q.is_empty() && k >= 80 {
            break;
        }
        let top = tool.toolbox.split(" › ").nth(1).unwrap_or("Other");
        push(format!("GeoLibre › {}", crate::i18n::location(top)), !q.is_empty(), tool);
    }
    let area = egui::ScrollArea::vertical().id_salt("mb_palette").auto_shrink([false, false]).show(ui, |ui| {
        if groups.is_empty() {
            ui.label(egui::RichText::new(tl!("No tools match your search.")).size(11.5).color(t.text_dim));
        }
        for (group, open, tools) in groups {
            egui::CollapsingHeader::new(egui::RichText::new(format!("{group} ({})", tools.len())).size(11.5).strong())
                .id_salt(("mb_group", &group, q.is_empty()))
                .default_open(open)
                .show(ui, |ui| {
                    for tool in tools {
                        let resp = {
                            let (r, resp) =
                                ui.allocate_exact_size(vec2(ui.available_width(), 26.0), crate::widgets::reorder_sense(ui, true));
                            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tl!(tool.name)));
                            if resp.hovered() {
                                ui.painter().rect_filled(r, CornerRadius::same(5), t.hover);
                            }
                            icons::paint(
                                ui.painter(),
                                Rect::from_center_size(pos2(r.min.x + 12.0, r.center().y), vec2(16.0, 16.0)),
                                crate::panes::tool_icon(tool.id),
                                t.icon,
                                t.accent,
                            );
                            let name: String = tl!(tool.name).chars().take(30).collect();
                            ui.painter().text(pos2(r.min.x + 26.0, r.center().y), Align2::LEFT_CENTER, name, regular(12.0), t.text);
                            resp
                        };
                        // The rule of the rows that reorder (#2958), here to drag onto the canvas:
                        // a finger swipes the list, and drags a tool only after a long press.
                        let start = crate::widgets::reorder_drag(ui, &resp, true);
                        drag_source(ui, start, &Add::Tool(tool.id), tl!(tool.name));
                        let resp = resp.on_hover_text(format!("{}\n{}", tl!(tool.name), tl!(tool.summary)));
                        if resp.clicked() {
                            add = Some(Add::Tool(tool.id));
                        }
                    }
                });
        }
    });
    crate::widgets::yield_touch_drag(ui.ctx(), area.id);
    if let Some(what) = add {
        // Clicked: to the right of the last node, or at the top left of the view.
        let zoom = app.mb.zoom.max(0.1);
        let view_min = (vec2(20.0, 20.0) / zoom - app.mb.pan).to_pos2();
        let at = match app.mb.graph.nodes.iter().max_by(|a, b| a.x.total_cmp(&b.x)) {
            Some(last) if last.x + 2.0 * model::COLUMN < view_min.x + canvas.width() / zoom => pos2(last.x + model::COLUMN, last.y),
            _ => view_min,
        };
        app.mb.add(&what, at);
    }
}

/// Makes a palette item draggable onto the canvas: the payload set when its drag `start`s, and
/// its name following the pointer while it is carried. The payload says so, not `resp.dragged()`:
/// after a long press egui has let go of the row's own drag.
fn drag_source(ui: &Ui, start: bool, what: &Add, label: &str) {
    if start {
        egui::DragAndDrop::set_payload(ui.ctx(), what.clone());
    }
    if egui::DragAndDrop::payload::<Add>(ui.ctx()).is_some_and(|d| *d == *what)
        && let Some(p) = ui.ctx().pointer_latest_pos()
    {
        let t = Tokens::get(ui.ctx());
        let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("mb_drag")));
        let galley = painter.layout_no_wrap(label.to_string(), semibold(12.0), t.text);
        let r = Rect::from_min_size(p + vec2(12.0, 8.0), galley.size() + vec2(16.0, 10.0));
        painter.rect(r, CornerRadius::same(6), t.pane, Stroke::new(1.5, kind_color(ModelNodeKind::Tool, &t)), egui::StrokeKind::Inside);
        painter.galley(r.min + vec2(8.0, 5.0), galley, t.text);
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    }
}

/// From graph units to the screen and back.
#[derive(Clone, Copy)]
struct View {
    origin: Pos2,
    pan: Vec2,
    zoom: f32,
}

impl View {
    fn to_screen(self, p: Pos2) -> Pos2 {
        self.origin + (p.to_vec2() + self.pan) * self.zoom
    }
    fn to_graph(self, p: Pos2) -> Pos2 {
        ((p - self.origin) / self.zoom - self.pan).to_pos2()
    }
    fn rect(self, r: Rect) -> Rect {
        Rect::from_min_max(self.to_screen(r.min), self.to_screen(r.max))
    }
}

fn bezier(a: Pos2, b: Pos2, zoom: f32) -> [Pos2; 4] {
    let dx = ((b.x - a.x).abs() / 2.0).max(40.0 * zoom);
    [a, pos2(a.x + dx, a.y), pos2(b.x - dx, b.y), b]
}

/// The distance from `p` to a wire.
fn wire_distance(pts: [Pos2; 4], p: Pos2) -> f32 {
    let at = |t: f32| {
        let u = 1.0 - t;
        let v = pts[0].to_vec2() * u * u * u
            + pts[1].to_vec2() * 3.0 * u * u * t
            + pts[2].to_vec2() * 3.0 * u * t * t
            + pts[3].to_vec2() * t * t * t;
        v.to_pos2()
    };
    (0..=32).map(|i| at(i as f32 / 32.0).distance(p)).fold(f32::INFINITY, f32::min)
}

fn canvas_ui(app: &mut RustGisApp, ui: &mut Ui, rect: Rect, t: &Tokens, problems: &[model::Problem]) {
    if app.mb.zoom <= 0.0 {
        app.mb.zoom = 1.0;
    }
    if app.mb.fit {
        app.mb.fit = false;
        fit(&mut app.mb, rect);
    }
    let bg = ui.interact(rect, egui::Id::unique("mb_canvas"), Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, t.canvas);
    // Zoom (Ctrl+wheel, pinch) about the pointer; the wheel pans.
    if bg.contains_pointer() || ui.rect_contains_pointer(rect) {
        let (zoom, scroll, pointer) = ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta, i.pointer.hover_pos()));
        if zoom != 1.0
            && let Some(p) = pointer
        {
            let view = View { origin: rect.min, pan: app.mb.pan, zoom: app.mb.zoom };
            let at = view.to_graph(p);
            app.mb.zoom = (app.mb.zoom * zoom).clamp(0.25, 2.5);
            app.mb.pan = (p - rect.min) / app.mb.zoom - at.to_vec2();
        } else if scroll != Vec2::ZERO {
            app.mb.pan += scroll / app.mb.zoom;
        }
    }
    let view = View { origin: rect.min, pan: app.mb.pan, zoom: app.mb.zoom };
    // A dotted grid.
    let step = 24.0 * view.zoom;
    if step > 6.0 {
        let start =
            view.to_screen(pos2((view.to_graph(rect.min).x / 24.0).floor() * 24.0, (view.to_graph(rect.min).y / 24.0).floor() * 24.0));
        let dot = if t.dark { Color32::from_white_alpha(18) } else { Color32::from_black_alpha(22) };
        let mut y = start.y;
        while y < rect.max.y {
            let mut x = start.x;
            while x < rect.max.x {
                painter.circle_filled(pos2(x, y), 1.0, dot);
                x += step;
            }
            y += step;
        }
    }
    if app.mb.graph.nodes.is_empty() {
        // Wrapped to the canvas, so a long language keeps it off the palette beside it.
        let hint = tl!("Drag a tool from the palette to start building, or add an input layer.");
        let mut job = egui::text::LayoutJob::simple(hint.to_string(), regular(13.0), t.text_dim, (rect.width() - 40.0).max(80.0));
        job.halign = egui::Align::Center;
        let galley = painter.layout_job(job);
        painter.galley(rect.center() - vec2(0.0, galley.size().y / 2.0), galley, t.text_dim);
    }
    let z = view.zoom;
    let node_of = |g: &ModelGraph, id: &str| g.nodes.iter().position(|n| n.id == id);

    // Wires, under the nodes.
    let pointer = ui.input(|i| i.pointer.hover_pos());
    let mut hovered_edge = None;
    for (i, e) in app.mb.graph.edges.iter().enumerate() {
        let (Some(a), Some(b)) = (node_of(&app.mb.graph, &e.from), node_of(&app.mb.graph, &e.to)) else { continue };
        let (Some(na), Some(nb)) = (app.mb.graph.nodes.get(a), app.mb.graph.nodes.get(b)) else { continue };
        let Some(k) = model::input_ports(nb).iter().position(|p| p.id == e.to_port) else { continue };
        let pts = bezier(view.to_screen(out_port_pos(na)), view.to_screen(in_port_pos(nb, k)), z);
        let near = pointer.is_some_and(|p| bg.hovered() && wire_distance(pts, p) < 6.0);
        if near {
            hovered_edge = Some(i);
        }
        let selected = app.mb.selected_edge == Some(i);
        let color = if selected {
            t.accent
        } else if near {
            t.text
        } else {
            t.text_dim
        };
        let width = if selected || near { 2.6 } else { 1.8 };
        painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
            pts,
            false,
            Color32::TRANSPARENT,
            Stroke::new(width * z.max(0.6), color),
        ));
        // An arrowhead at the port.
        let tip = pts[3];
        let s = 6.0 * z;
        painter.add(egui::Shape::convex_polygon(
            vec![
                pos2(tip.x - PORT_R * z, tip.y),
                pos2(tip.x - PORT_R * z - s, tip.y - s * 0.6),
                pos2(tip.x - PORT_R * z - s, tip.y + s * 0.6),
            ],
            color,
            Stroke::NONE,
        ));
    }

    // Nodes.
    let titles: Vec<String> = app.mb.graph.nodes.iter().map(model::title).collect();
    let mut drag_moved = false;
    let mut clicked_node = None;
    let mut drag_started = false;
    let mut menu_action: Option<(String, &'static str)> = None;
    for i in 0..app.mb.graph.nodes.len() {
        let Some(n) = app.mb.graph.nodes.get(i).cloned() else { continue };
        let r = view.rect(node_rect(&n));
        if !r.intersects(rect.expand(50.0)) {
            continue;
        }
        let resp = ui.interact(r.intersect(rect), egui::Id::unique(("mb_node", &n.id)), Sense::click_and_drag());
        if resp.drag_started() {
            drag_started = true;
            clicked_node = Some(n.id.clone());
        }
        if resp.dragged() {
            let d = resp.drag_delta() / z;
            if let Some(m) = app.mb.graph.nodes.get_mut(i) {
                m.x += d.x;
                m.y += d.y;
            }
            drag_moved = true;
        }
        if resp.clicked() {
            clicked_node = Some(n.id.clone());
        }
        resp.context_menu(|ui| {
            if n.kind == ModelNodeKind::Tool && ui.button(tl!("Keep Result")).clicked() {
                menu_action = Some((n.id.clone(), "keep"));
                ui.close();
            }
            if ui.button(tl!("Duplicate")).clicked() {
                menu_action = Some((n.id.clone(), "duplicate"));
                ui.close();
            }
            if ui.button(tl!("Delete")).clicked() {
                menu_action = Some((n.id.clone(), "delete"));
                ui.close();
            }
        });
        let problem = problems.iter().any(|p| p.node.as_deref() == Some(n.id.as_str()));
        let status = app.mb.status.get(&n.id).copied();
        let selected = app.mb.selected.as_deref() == Some(n.id.as_str());
        paint_node(&painter, t, &n, titles.get(i).map(String::as_str).unwrap_or(""), r, z, selected, problem, status, resp.hovered());
    }
    if drag_started {
        // The position before the drag, for undo.
        let mut before = app.mb.graph.clone();
        if let Some(id) = &clicked_node
            && let Some(n) = before.nodes.iter_mut().find(|n| &n.id == id)
            && let Some(m) = app.mb.graph.nodes.iter().find(|m| &m.id == id)
        {
            n.x = m.x;
            n.y = m.y;
        }
        app.mb.edit();
        if let Some(last) = app.mb.undo.last_mut() {
            last.graph = before;
        }
    }
    let _ = drag_moved;
    if let Some(id) = clicked_node {
        app.mb.selected = Some(id);
        app.mb.selected_edge = None;
    }
    if let Some((id, action)) = menu_action {
        app.mb.selected = Some(id.clone());
        match action {
            "keep" => keep_result(&mut app.mb, &id),
            "duplicate" => {
                app.mb.duplicate_selected();
            }
            _ => {
                app.mb.delete_selected();
            }
        }
    }

    // Ports, over the nodes: drag from an output to an input to wire them.
    let mut drop_target: Option<(String, &'static str, bool)> = None;
    let pointer_now = ui.input(|i| i.pointer.interact_pos());
    let wiring = app.mb.wiring.clone();
    for n in app.mb.graph.nodes.clone() {
        let ins = model::input_ports(&n);
        for (k, port) in ins.iter().enumerate() {
            let p = view.to_screen(in_port_pos(&n, k));
            let wired = app.mb.graph.edges.iter().any(|e| e.to == n.id && e.to_port == port.id);
            let hot = wiring.as_ref().is_some_and(|w| w != &n.id) && pointer_now.is_some_and(|q| q.distance(p) < 14.0 * z.max(0.7));
            if hot {
                drop_target = Some((n.id.clone(), port.id, port.many));
            }
            let fill = if wired { kind_color(n.kind, t) } else { t.pane };
            let ring = if port.required && !wired { t.red } else { kind_color(n.kind, t) };
            painter.circle(p, PORT_R * z * if hot { 1.5 } else { 1.0 }, fill, Stroke::new(1.5, ring));
        }
        if model::output_ports(&n).is_empty() {
            continue;
        }
        let p = view.to_screen(out_port_pos(&n));
        let pr = Rect::from_center_size(p, Vec2::splat(18.0 * z.max(0.7)));
        let resp = ui.interact(pr, egui::Id::unique(("mb_out", &n.id)), Sense::drag()).on_hover_text(tl!("Drag to an input to connect"));
        if resp.drag_started() {
            app.mb.wiring = Some(n.id.clone());
        }
        let c = kind_color(n.kind, t);
        painter.circle(p, PORT_R * z * if resp.hovered() { 1.4 } else { 1.0 }, c, Stroke::new(1.5, t.pane));
    }
    // The wire being drawn.
    if let Some(from) = app.mb.wiring.clone() {
        if let (Some(n), Some(q)) = (app.mb.graph.nodes.iter().find(|n| n.id == from), pointer_now) {
            let a = view.to_screen(out_port_pos(n));
            let pts = bezier(a, q, z);
            painter.add(egui::epaint::CubicBezierShape::from_points_stroke(pts, false, Color32::TRANSPARENT, Stroke::new(2.0, t.accent)));
        }
        if ui.input(|i| i.pointer.any_released()) {
            app.mb.wiring = None;
            match drop_target {
                Some((to, port, many)) => {
                    if let Err(e) = app.mb.connect(&from, &to, port, many) {
                        app.mb.log(tl!(e), LogKind::Error);
                    }
                }
                None => {
                    // Dropped on an output-less spot: on a node, its first free input.
                    let hit = pointer_now.and_then(|q| {
                        app.mb.graph.nodes.iter().rev().find(|n| n.id != from && view.rect(node_rect(n)).contains(q)).cloned()
                    });
                    if let Some(n) = hit {
                        let ports = model::input_ports(&n);
                        let free =
                            ports.iter().find(|p| !app.mb.graph.edges.iter().any(|e| e.to == n.id && e.to_port == p.id)).or(ports.first());
                        if let Some(p) = free {
                            let (id, many) = (p.id, p.many);
                            if let Err(e) = app.mb.connect(&from, &n.id, id, many) {
                                app.mb.log(tl!(e), LogKind::Error);
                            }
                        }
                    }
                }
            }
        }
        ui.ctx().request_repaint();
    }

    // The background: drag to pan, click to select a wire or clear the selection.
    if bg.dragged() && app.mb.wiring.is_none() {
        app.mb.pan += bg.drag_delta() / z;
    }
    if bg.clicked() {
        app.mb.selected = None;
        app.mb.selected_edge = hovered_edge;
    }
    bg.context_menu(|ui| {
        if let Some(i) = hovered_edge.or(app.mb.selected_edge)
            && ui.button(tl!("Remove Connection")).clicked()
        {
            app.mb.selected = None;
            app.mb.selected_edge = Some(i);
            app.mb.delete_selected();
            ui.close();
        }
        if ui.button(tl!("Add Input")).clicked() {
            let at = ui.ctx().input(|i| i.pointer.latest_pos()).map(|p| view.to_graph(p)).unwrap_or(pos2(40.0, 40.0));
            app.mb.add(&Add::Input, at);
            ui.close();
        }
        if ui.button(tl!("Add Output")).clicked() {
            let at = ui.ctx().input(|i| i.pointer.latest_pos()).map(|p| view.to_graph(p)).unwrap_or(pos2(40.0, 40.0));
            app.mb.add(&Add::Output, at);
            ui.close();
        }
    });
    if hovered_edge.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    // A tool dropped from the palette, centred under the pointer.
    if let Some(what) = bg.dnd_release_payload::<Add>()
        && let Some(p) = ui.input(|i| i.pointer.interact_pos())
    {
        let at = view.to_graph(p) - vec2(NODE_W / 2.0, 25.0);
        app.mb.add(&what, at);
    }
    // Zoom buttons, bottom right.
    let zr = Rect::from_min_size(pos2(rect.max.x - 112.0, rect.max.y - 36.0), vec2(104.0, 28.0));
    let mut zui = ui.new_child(egui::UiBuilder::new().max_rect(zr));
    zui.horizontal(|ui| {
        if ui.small_button("−").on_hover_text(tl!("Zoom out")).clicked() {
            zoom_about(&mut app.mb, rect, 1.0 / 1.25);
        }
        ui.label(egui::RichText::new(format!("{:.0}%", app.mb.zoom * 100.0)).size(11.0).color(t.text_dim));
        if ui.small_button("+").on_hover_text(tl!("Zoom in")).clicked() {
            zoom_about(&mut app.mb, rect, 1.25);
        }
    });
}

fn zoom_about(mb: &mut ModelDesigner, rect: Rect, f: f32) {
    let view = View { origin: rect.min, pan: mb.pan, zoom: mb.zoom };
    let c = view.to_graph(rect.center());
    mb.zoom = (mb.zoom * f).clamp(0.25, 2.5);
    mb.pan = (rect.center() - rect.min) / mb.zoom - c.to_vec2();
}

/// Fits the whole graph into the canvas (no closer than 100%).
fn fit(mb: &mut ModelDesigner, rect: Rect) {
    let Some(bounds) = mb.graph.nodes.iter().map(node_rect).reduce(|a, b| a.union(b)) else {
        mb.zoom = 1.0;
        mb.pan = Vec2::ZERO;
        return;
    };
    let bounds = bounds.expand(30.0);
    let zoom = (rect.width() / bounds.width()).min(rect.height() / bounds.height()).clamp(0.25, 1.0);
    mb.zoom = zoom;
    mb.pan = (rect.size() / zoom - bounds.size()) / 2.0 - bounds.min.to_vec2();
}

fn paint_node(
    painter: &egui::Painter,
    t: &Tokens,
    n: &ModelNode,
    title: &str,
    r: Rect,
    z: f32,
    selected: bool,
    problem: bool,
    status: Option<Status>,
    hovered: bool,
) {
    let color = kind_color(n.kind, t);
    let round = match n.kind {
        ModelNodeKind::Tool => CornerRadius::same((6.0 * z).round().clamp(1.0, 255.0) as u8),
        _ => CornerRadius::same((r.height() / 2.0).round().clamp(1.0, 255.0) as u8),
    };
    // A soft shadow, then the card.
    painter.rect_filled(r.translate(vec2(0.0, 2.0 * z)), round, t.shadow);
    let fill = t.pane.lerp_to_gamma(color, if t.dark { 0.16 } else { 0.10 });
    let (stroke_c, stroke_w) = match (status, problem, selected) {
        (Some(Status::Error), ..) => (t.red, 2.4),
        (_, _, true) => (t.accent, 2.4),
        (_, true, _) => (t.red, 1.6),
        (Some(Status::Done), ..) => (t.green, 2.0),
        _ if hovered => (color, 1.8),
        _ => (color.gamma_multiply(0.75), 1.2),
    };
    if selected {
        painter.rect_stroke(r.expand(3.0), round, Stroke::new(3.0, t.accent.gamma_multiply(0.25)), egui::StrokeKind::Outside);
    }
    painter.rect(r, round, fill, Stroke::new(stroke_w, stroke_c), egui::StrokeKind::Inside);
    if n.kind == ModelNodeKind::Tool {
        // The tool's band.
        let band = Rect::from_min_max(r.min, pos2(r.min.x + 4.0 * z, r.max.y));
        painter.rect_filled(band, CornerRadius { nw: round.nw, sw: round.sw, ne: 0, se: 0 }, color);
    }
    if z < 0.4 {
        return;
    }
    let pad = if n.kind == ModelNodeKind::Tool { 12.0 } else { 18.0 } * z;
    let kind = match n.kind {
        ModelNodeKind::Input => tl!("INPUT").to_string(),
        ModelNodeKind::Output => tl!("OUTPUT").to_string(),
        ModelNodeKind::Tool => model::tool_of(n)
            .map(|s| crate::i18n::location(s.toolbox.split(" › ").last().unwrap_or("")).to_uppercase())
            .unwrap_or_else(|| tl!("UNKNOWN TOOL").to_string()),
    };
    let top = if n.kind == ModelNodeKind::Tool { r.min.y + 13.0 * z } else { r.center().y - 8.0 * z };
    let max_chars = (24.0 * (NODE_W * z - pad - 20.0 * z) / (NODE_W * z - 30.0 * z)).max(6.0) as usize;
    let clip = |s: &str, n: usize| -> String {
        if s.chars().count() > n { format!("{}…", s.chars().take(n.saturating_sub(1)).collect::<String>()) } else { s.to_string() }
    };
    painter.text(pos2(r.min.x + pad, top), Align2::LEFT_CENTER, clip(&kind, max_chars + 4), regular(9.5 * z), color);
    let shown = if n.kind == ModelNodeKind::Tool { clip(tl!(title), max_chars) } else { crate::i18n::shaped(&clip(title, max_chars)) };
    painter.text(pos2(r.min.x + pad, top + 15.0 * z), Align2::LEFT_CENTER, shown, semibold(12.5 * z), t.text);
    // Status, top right.
    let badge = pos2(r.max.x - 14.0 * z, r.min.y + 14.0 * z);
    match (status, problem) {
        (Some(Status::Done), _) => {
            painter.circle_filled(badge, 7.0 * z, t.green);
            painter.text(badge, Align2::CENTER_CENTER, "✔", regular(9.0 * z), Color32::WHITE);
        }
        (Some(Status::Error), _) | (None, true) => {
            painter.circle_filled(badge, 7.0 * z, t.red);
            painter.text(badge, Align2::CENTER_CENTER, "!", semibold(10.0 * z), Color32::WHITE);
        }
        _ => {}
    }
    if n.kind == ModelNodeKind::Tool && z >= 0.55 {
        for (k, port) in model::input_ports(n).iter().enumerate() {
            let y = r.min.y + (HEADER + k as f32 * PORT_ROW + PORT_ROW / 2.0) * z;
            let label = format!("{}{}", tl!(port.label), if port.required { " *" } else { "" });
            painter.text(pos2(r.min.x + 12.0 * z, y), Align2::LEFT_CENTER, clip(&label, max_chars + 4), regular(10.5 * z), t.text_dim);
        }
    }
}

/// Adds an output for a tool's result, to its right, named after the tool.
fn keep_result(mb: &mut ModelDesigner, id: &str) {
    let Some(n) = mb.graph.nodes.iter().find(|n| n.id == id).cloned() else { return };
    let kept =
        mb.graph.edges.iter().any(|e| e.from == id && mb.graph.nodes.iter().any(|m| m.id == e.to && m.kind == ModelNodeKind::Output));
    if kept {
        return;
    }
    let base = model::title(&n);
    let mut name = base.clone();
    let mut k = 1;
    while mb.graph.nodes.iter().any(|m| m.kind == ModelNodeKind::Output && m.name.as_deref() == Some(name.as_str())) && k < 1000 {
        k += 1;
        name = format!("{base} {k}");
    }
    let out = mb.add(&Add::Output, pos2(n.x + model::COLUMN, n.y));
    if let Some(o) = mb.graph.nodes.iter_mut().find(|m| m.id == out) {
        o.name = Some(name);
    }
    // One edit with the node just added.
    mb.graph.edges.push(ModelEdge { from: id.into(), from_port: OUT.into(), to: out, to_port: IN.into() });
}

/// The selected node's settings; with none selected, the model's problems and saved models.
fn inspector_ui(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, problems: &[model::Problem]) {
    egui::ScrollArea::vertical().id_salt("mb_inspector").auto_shrink([false, false]).show(ui, |ui| {
        let Some(i) = app.mb.selected.as_ref().and_then(|id| app.mb.graph.nodes.iter().position(|n| &n.id == id)) else {
            overview(app, ui, t, problems);
            return;
        };
        let Some(n) = app.mb.graph.nodes.get(i).cloned() else { return };
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 5.0, kind_color(n.kind, t));
            let title = match n.kind {
                ModelNodeKind::Tool => tl!(&model::title(&n)).to_string(),
                ModelNodeKind::Input => tl!("Input").to_string(),
                ModelNodeKind::Output => tl!("Output").to_string(),
            };
            ui.label(egui::RichText::new(title).font(semibold(14.0)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if crate::widgets::icon_button(ui, "delete", tl!("Delete node")).clicked() {
                    app.mb.delete_selected();
                }
            });
        });
        for p in problems.iter().filter(|p| p.node.as_deref() == Some(n.id.as_str())) {
            ui.label(egui::RichText::new(&p.message).size(11.5).color(t.red));
        }
        ui.add_space(6.0);
        match n.kind {
            ModelNodeKind::Input => input_settings(app, ui, i, &n),
            ModelNodeKind::Output => {
                let input_label = ui.label(egui::RichText::new(tl!("Result name")).size(12.0));
                let mut name = n.name.clone().unwrap_or_default();
                let r = ui
                    .add(egui::TextEdit::singleline(&mut name).hint_text(tl!("Model output")).desired_width(f32::INFINITY))
                    .labelled_by(input_label.id);
                if r.gained_focus() {
                    app.mb.edit();
                }
                if r.changed()
                    && let Some(m) = app.mb.graph.nodes.get_mut(i)
                {
                    m.name = Some(name);
                }
                ui.label(
                    egui::RichText::new(tl!("The result wired into this output is added to the map under this name."))
                        .size(11.0)
                        .color(t.text_dim),
                );
            }
            ModelNodeKind::Tool => tool_settings(app, ui, t, i, &n),
        }
    });
}

fn input_settings(app: &mut RustGisApp, ui: &mut Ui, i: usize, n: &ModelNode) {
    let input_label = ui.label(egui::RichText::new(tl!("Layer")).size(12.0));
    let mut names: Vec<String> = app.session.map().layers.iter().map(|l| l.name.clone()).collect();
    names.extend(app.session.project.tables.iter().map(|t| t.name.clone()));
    let cur = n.layer.clone().unwrap_or_default();
    let shown = if cur.is_empty() { tl!("Choose a layer…").to_string() } else { cur.clone() };
    let mut picked = None;
    egui::ComboBox::from_id_salt(("mb_layer", &n.id))
        .selected_text(crate::i18n::shaped(&shown))
        .width(ui.available_width() - 4.0)
        .show_ui(ui, |ui| {
            for name in names {
                if ui.selectable_label(name == cur, crate::i18n::shaped(&name)).clicked() {
                    picked = Some(name);
                }
            }
        })
        .response
        .labelled_by(input_label.id);
    if let Some(name) = picked {
        pick_input(app, i, name);
    }
}

fn pick_input(app: &mut RustGisApp, i: usize, name: String) {
    let Some(node) = app.mb.graph.nodes.get(i) else { return };
    let missing = &app.mb.missing_nodes;
    let renamed = missing.renamed.contains_key(&node.id) && node.layer.as_deref().is_some_and(|old| old.trim().eq_ignore_ascii_case(&name));
    let mut confirmation = None;
    if app.session.map().layers.iter().filter(|l| l.name.eq_ignore_ascii_case(&name)).nth(1).is_some()
        || (rustgis_engine::project::find_table(&app.session.project.tables, &name).is_some()
            && app.session.map().layer_by_name(&name).is_some())
    {
        app.mb.log(input_recovery(app, &name, renamed), LogKind::Error);
        return;
    }
    if renamed || node.layer.as_ref() == Some(&name) {
        // Reselecting a unique layer can settle a previously missing binding.
        if !(renamed || missing.tables.contains(&node.id) || missing.layers.contains(&node.id)) {
            return;
        }
        let unique = if renamed {
            confirmation = selected_layer(app, &name);
            confirmation.is_some()
        } else {
            app.session.project.maps.iter().flat_map(|m| &m.layers).filter(|l| l.name.eq_ignore_ascii_case(&name)).count() == 1
        };
        if !unique || rustgis_engine::project::find_table(&app.session.project.tables, &name).is_some() {
            app.mb.log(input_recovery(app, &name, renamed), LogKind::Error);
            return;
        }
    }
    app.mb.edit();
    if let Some(node) = app.mb.graph.nodes.get_mut(i) {
        app.mb.missing_nodes.forget(&node.id);
        if let Some((map, layer)) = confirmation {
            app.mb.missing_nodes.renamed.insert(node.id.clone(), RenamedInput::Selected(map, layer));
        }
        node.layer = Some(name);
    }
}

/// Resolves the named input independently, so a join's fields come from its join input.
fn source_input(app: &RustGisApp, n: &ModelNode, input: &str) -> Option<String> {
    match app.mb.graph.edges.iter().find(|e| e.to == n.id && e.to_port == input) {
        Some(e) => app.mb.graph.nodes.iter().find(|u| u.id == e.from && u.kind == ModelNodeKind::Input).and_then(|u| u.layer.clone()),
        None => n.params.get(input).and_then(Value::as_str).map(str::to_string),
    }
}

/// The dataset of a known model input, whose fields its field parameters offer. Numeric parameters refer strictly to a standalone table ID;
/// a wire takes precedence, and tool-produced schemas remain unknown until execution.
fn input_dataset<'a>(app: &'a RustGisApp, n: &ModelNode, input: &str) -> Option<&'a rustgis_engine::data::Dataset> {
    if !app.mb.graph.edges.iter().any(|e| e.to == n.id && e.to_port == input)
        && let Some(id) = n.params.get(input).and_then(Value::as_u64)
    {
        return app.session.project.table(u32::try_from(id).ok()?).map(|t| &t.dataset);
    }
    let name = source_input(app, n, input)?;
    crate::panes::input_dataset(&app.session, &name)
}

fn tool_settings(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, i: usize, n: &ModelNode) {
    let Some(spec) = model::tool_of(n) else {
        ui.label(
            egui::RichText::new(tl!("RustGIS doesn't have this tool. Install the tools it comes from, or delete the node."))
                .size(11.5)
                .color(t.text_dim),
        );
        return;
    };
    ui.label(egui::RichText::new(tl!(spec.summary)).size(11.5).color(t.text_dim));
    ui.add_space(6.0);

    let mut set: Option<(&'static str, Value)> = None;
    let mut focus = false;
    let mut unwire: Option<&'static str> = None;
    for p in spec.params {
        let label = ui.label(egui::RichText::new(format!("{}{}", tl!(p.label), if p.required { " *" } else { "" })).size(12.0));
        let label_id = label.id;
        if !p.help.is_empty() {
            label.on_hover_text(p.help);
        }
        let cur = n.params.get(p.name).cloned().unwrap_or(Value::Null);
        let text = match &cur {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            v => v.to_string(),
        };
        let default = p.default.trim_matches('"').to_string();
        if let Some((kind, _)) = model::port_kind(p.kind) {
            let from: Vec<String> = app
                .mb
                .graph
                .edges
                .iter()
                .filter(|e| e.to == n.id && e.to_port == p.name)
                .filter_map(|e| app.mb.graph.nodes.iter().find(|u| u.id == e.from).map(model::title))
                .collect();
            if !from.is_empty() {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(crate::i18n::shaped(&format!("← {}", from.join(", ")))).size(12.0).color(t.accent_text));
                    if ui.small_button("×").on_hover_text(tl!("Disconnect")).clicked() {
                        unwire = Some(p.name);
                    }
                });
                ui.add_space(4.0);
                continue;
            }
            // Not wired: a layer of the map by name.
            let names: Vec<String> = app
                .session
                .map()
                .layers
                .iter()
                .filter(|l| match (p.kind, kind) {
                    (ParamKind::PolygonLayer, _) => l.geometry_type() == GeometryType::Polygon,
                    (ParamKind::LineLayer, _) => l.geometry_type() == GeometryType::Polyline,
                    (ParamKind::PointLayer, _) => l.geometry_type() == GeometryType::Point,
                    (_, PortKind::Raster) => l.is_raster(),
                    (_, PortKind::Vector) => !l.is_raster(),
                    _ => true,
                })
                .map(|l| l.name.clone())
                .collect();
            let shown = if text.is_empty() { tl!("Connect, or pick a layer").to_string() } else { text.clone() };
            egui::ComboBox::from_id_salt(("mb_p", &n.id, p.name))
                .selected_text(crate::i18n::shaped(&shown))
                .width(ui.available_width() - 4.0)
                .show_ui(ui, |ui| {
                    if ui.selectable_label(text.is_empty(), "—").clicked() {
                        set = Some((p.name, Value::Null));
                    }
                    for name in names {
                        if ui.selectable_label(name == text, crate::i18n::shaped(&name)).clicked() {
                            set = Some((p.name, json!(name)));
                        }
                    }
                })
                .response
                .on_hover_text(tl!(p.label));
            ui.add_space(4.0);
            continue;
        }
        if let Some(input) = crate::fieldlists::input(p.kind) {
            let fields = input_dataset(app, n, input).map(|d| d.fields.as_slice());
            let edit = ui.push_id(("mb_list", &n.id, p.name), |ui| crate::fieldlists::show(ui, p.kind, &cur, fields)).inner;
            if edit.checkpoint {
                app.mb.edit();
            }
            if let Some(value) = edit.value
                && let Some(node) = app.mb.graph.nodes.get_mut(i)
            {
                set_param(node, p.name, value);
            }
            ui.add_space(4.0);
            continue;
        }
        let fields: Vec<&str> =
            if matches!(p.kind, ParamKind::Field | ParamKind::FieldNames | ParamKind::NumericField | ParamKind::CoordinateField) {
                crate::panes::layer_for_param(spec, p.name)
                    .and_then(|input| input_dataset(app, n, input.name))
                    .map(|d| {
                        // As the Tools pane offers them.
                        d.fields
                            .iter()
                            .enumerate()
                            .filter(|(i, _)| crate::panes::takes_field(p.kind, d, *i))
                            .map(|(_, f)| f.name.as_str())
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
        match p.kind {
            ParamKind::Bool => {
                let mut on = cur.as_bool().unwrap_or(text == "true" || (cur.is_null() && default == "true"));
                if ui.checkbox(&mut on, "").on_hover_text(tl!(p.label)).changed() {
                    set = Some((p.name, json!(on)));
                }
            }
            ParamKind::Choice(c) => {
                let shown = if text.is_empty() {
                    if default.is_empty() { "—".to_string() } else { tl!(&default).to_string() }
                } else {
                    tl!(&text).to_string()
                };
                egui::ComboBox::from_id_salt(("mb_p", &n.id, p.name))
                    .selected_text(shown)
                    .width(ui.available_width() - 4.0)
                    .show_ui(ui, |ui| {
                        for o in c {
                            if ui.selectable_label(*o == text, tl!(o)).clicked() {
                                set = Some((p.name, json!(o)));
                            }
                        }
                    })
                    .response
                    .on_hover_text(tl!(p.label));
            }
            ParamKind::Field | ParamKind::FieldNames | ParamKind::NumericField
                if spec.id.starts_with("geolibre:") || p.kind == ParamKind::FieldNames =>
            {
                let mut value = text;
                // As the text box below says it, when the input's fields aren't known yet.
                let hint = if default.is_empty() && fields.is_empty() && p.kind != ParamKind::FieldNames {
                    tl!("A field (known once the model runs)")
                } else {
                    &default
                };
                let response = crate::panes::field_suggestions(
                    ui,
                    egui::Id::unique(("mb_p", &n.id, p.name)),
                    &mut value,
                    tl!(p.label),
                    hint,
                    fields.iter().copied(),
                    p.kind == ParamKind::FieldNames,
                );
                if response.gained_focus() {
                    focus = true;
                }
                if response.changed() {
                    let value = if value.is_empty() { Value::Null } else { json!(value) };
                    if response.has_focus() {
                        if let Some(m) = app.mb.graph.nodes.get_mut(i) {
                            set_param(m, p.name, value);
                        }
                    } else {
                        set = Some((p.name, value));
                    }
                }
            }
            ParamKind::Field | ParamKind::NumericField | ParamKind::CoordinateField if !fields.is_empty() => {
                let shown = if text.is_empty() { "—".to_string() } else { text.clone() };
                egui::ComboBox::from_id_salt(("mb_p", &n.id, p.name))
                    .selected_text(shown)
                    .width(ui.available_width() - 4.0)
                    .show_ui(ui, |ui| {
                        if !p.required && ui.selectable_label(text.is_empty(), "—").clicked() {
                            set = Some((p.name, Value::Null));
                        }
                        for f in &fields {
                            if ui.selectable_label(*f == text, *f).clicked() {
                                set = Some((p.name, json!(f)));
                            }
                        }
                    })
                    .response
                    .labelled_by(label_id)
                    .on_hover_text(tl!(p.label));
            }
            _ => {
                let mut s = text.clone();
                let hint =
                    if default.is_empty() && matches!(p.kind, ParamKind::Field | ParamKind::NumericField | ParamKind::CoordinateField) {
                        tl!("A field (known once the model runs)").to_string()
                    } else {
                        default.clone()
                    };
                let r = ui.add(egui::TextEdit::singleline(&mut s).hint_text(hint).desired_width(f32::INFINITY)).on_hover_text(tl!(p.label));
                if r.gained_focus() {
                    focus = true;
                }
                if r.changed() {
                    let v = if s.trim().is_empty() {
                        Value::Null
                    } else if p.kind == ParamKind::Number {
                        s.trim().parse::<f64>().map(|x| json!(x)).unwrap_or_else(|_| json!(s))
                    } else {
                        json!(s)
                    };
                    // Typing goes into the model as it is typed, as one undo step from focus.
                    if let Some(m) = app.mb.graph.nodes.get_mut(i) {
                        set_param(m, p.name, v);
                    }
                }
            }
        }
        ui.add_space(4.0);
    }
    if focus {
        app.mb.edit();
    }
    if let Some((k, v)) = set {
        app.mb.edit();
        if let Some(m) = app.mb.graph.nodes.get_mut(i) {
            set_param(m, k, v);
        }
    }
    if let Some(port) = unwire {
        app.mb.edit();
        app.mb.graph.edges.retain(|e| !(e.to == n.id && e.to_port == port));
    }
    ui.add_space(8.0);
    ui.separator();
    let kept = app
        .mb
        .graph
        .edges
        .iter()
        .any(|e| e.from == n.id && app.mb.graph.nodes.iter().any(|m| m.id == e.to && m.kind == ModelNodeKind::Output));
    ui.label(
        egui::RichText::new(tl!("A result that only feeds other tools is removed once the model has run; add an output to keep it."))
            .size(11.0)
            .color(t.text_dim),
    );
    if ui.add_enabled(!kept, egui::Button::new(if kept { tl!("This result is kept") } else { tl!("Keep this result") })).clicked() {
        keep_result(&mut app.mb, &n.id);
    }
}

fn set_param(n: &mut ModelNode, k: &str, v: Value) {
    if !n.params.is_object() {
        n.params = json!({});
    }
    if let Value::Object(o) = &mut n.params {
        if v.is_null() {
            o.remove(k);
        } else {
            o.insert(k.to_string(), v);
        }
    }
}

/// With nothing selected: how to build, what's wrong, and the project's models.
fn overview(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, problems: &[model::Problem]) {
    ui.label(egui::RichText::new(tl!("Model")).font(semibold(14.0)));
    ui.add_space(4.0);
    for line in [
        "Drag tools from the palette onto the canvas.",
        "Add an input for each layer the model reads.",
        "Drag from a node's right port to another node's left port to connect them.",
        "Add an output to keep a result under a name.",
    ] {
        ui.label(egui::RichText::new(format!("• {}", tl!(line))).size(11.5).color(t.text_dim));
    }
    ui.add_space(8.0);
    let general: Vec<&model::Problem> = problems.iter().filter(|p| p.node.is_none()).collect();
    for p in &general {
        ui.label(egui::RichText::new(&p.message).size(11.5).color(t.red));
    }
    let counted = problems.len() - general.len();
    if counted > 0 {
        ui.label(
            egui::RichText::new(crate::i18n::fmt("{n} nodes need attention (marked !).", &[("n", &counted.to_string())]))
                .size(11.5)
                .color(t.red),
        );
    }
    let models: Vec<(String, usize)> = app
        .session
        .project
        .models
        .iter()
        .map(|m| (m.name.clone(), m.graph.as_ref().map(|g| g.nodes.len()).unwrap_or(m.steps.len())))
        .collect();
    if models.is_empty() {
        return;
    }
    ui.add_space(10.0);
    ui.separator();
    ui.label(egui::RichText::new(tl!("Saved models")).font(semibold(13.0)));
    let mut remove = None;
    for (name, n) in models {
        ui.horizontal(|ui| {
            let current = app.mb.saved_as.as_deref() == Some(name.as_str());
            let label = egui::RichText::new(crate::i18n::fmt("{name} ({n} nodes)", &[("name", &name), ("n", &n.to_string())])).size(12.0);
            if ui.selectable_label(current, label).on_hover_text(tl!("Open")).clicked() && !current {
                request(app, Pending::Open(name.clone()));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("×").on_hover_text(tl!("Delete Model")).clicked() {
                    remove = Some(name.clone());
                }
            });
        });
    }
    if let Some(name) = remove {
        match app.run("model.remove", json!({"name": name})) {
            Ok(_) => {
                // The canvas keeps the model, now unsaved.
                if app.mb.saved_as.as_deref() == Some(name.as_str()) {
                    app.mb.saved_as = None;
                    app.mb.saved = ModelGraph::default();
                }
            }
            Err(e) => app.mb.log(e, LogKind::Error),
        }
    }
}

fn log_ui(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, problems: &[model::Problem]) {
    egui::ScrollArea::vertical().id_salt("mb_log").auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
        if problems.is_empty() && app.mb.log.is_empty() {
            let text = if app.mb.graph.nodes.is_empty() { tl!("Messages appear here.") } else { tl!("The model is ready to run.") };
            ui.label(egui::RichText::new(text).size(11.5).color(t.text_dim));
        }
        if app.mb.log.is_empty() {
            for p in problems.iter().take(20) {
                let node = p.node.as_ref().and_then(|id| app.mb.graph.nodes.iter().find(|n| &n.id == id)).map(model::title);
                let line = match node {
                    Some(n) => format!("{n}: {}", p.message),
                    None => p.message.clone(),
                };
                let r =
                    ui.add(egui::Label::new(egui::RichText::new(crate::i18n::shaped(&line)).size(11.5).color(t.red)).sense(Sense::click()));
                if let Some(id) = &p.node
                    && r.on_hover_text(tl!("Click to select the node")).clicked()
                {
                    app.mb.selected = Some(id.clone());
                    app.mb.selected_edge = None;
                }
            }
        }
        for (i, (line, kind)) in app.mb.log.iter().enumerate() {
            let c = match kind {
                LogKind::Info => t.text,
                LogKind::Ok => t.green,
                LogKind::Error => {
                    ui.push_id(i, |ui| crate::diagnosticlog::error_line(ui, line, |text| text.size(11.5).color(t.red)));
                    continue;
                }
            };
            ui.label(egui::RichText::new(line).size(11.5).color(c));
        }
    });
}

/// Asks before dropping unsaved changes.
fn confirm(app: &mut RustGisApp, ctx: &egui::Context) {
    let Some(p) = app.mb.confirm.clone() else { return };
    let mut answer = None;
    egui::Modal::new(egui::Id::unique("mb_confirm")).show(ctx, |ui| {
        ui.set_width(320.0);
        ui.label(egui::RichText::new(tl!("Discard unsaved changes to the current model?")).strong());
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button(tl!("Save")).clicked() {
                answer = Some(1);
            }
            if ui.button(tl!("Discard")).clicked() {
                answer = Some(2);
            }
            if ui.button(tl!("Cancel")).clicked() {
                answer = Some(0);
            }
        });
    });
    if let Some(answer) = answer {
        answer_confirm(app, answer, p);
    }
}

/// Applies the user's answer (`1` Save, `2` Discard, anything else Cancel) to the pending action.
/// A failed save keeps the question and its action, and leaves queued imports waiting.
fn answer_confirm(app: &mut RustGisApp, answer: i32, p: Pending) {
    match answer {
        1 => {
            app.mb.confirm = None;
            if save(app) {
                proceed(app, p);
                follow_queued_import(app);
            } else {
                app.mb.confirm = Some(p);
            }
        }
        2 => {
            app.mb.confirm = None;
            proceed(app, p);
            follow_queued_import(app);
        }
        _ => {
            app.mb.confirm = None;
            follow_queued_import(app);
        }
    }
}

/// Drops the canvas of a project no longer open (its model would be saved into this one).
pub(crate) fn forget_old_project(app: &mut RustGisApp) {
    if app.mb.project != app.session.project_starts {
        let dropped_imports = app.mb.queued_imports.len() + usize::from(matches!(app.mb.confirm, Some(Pending::Import(_))));
        if dropped_imports == 1 {
            app.session
                .notify(tl!("A model file picked before another project opened wasn't imported: import it again.").to_string(), false);
        } else if dropped_imports > 1 {
            app.session.notify(
                crate::i18n::fmt(
                    "{n} model files picked before another project opened weren't imported: import them again.",
                    &[("n", &dropped_imports.to_string())],
                ),
                false,
            );
        }
        // The runs still to land stay, so each one's landing is still matched with its own.
        app.mb = ModelDesigner {
            project: app.session.project_starts,
            search: std::mem::take(&mut app.mb.search),
            running: std::mem::take(&mut app.mb.running),
            ..Default::default()
        };
    }
}

/// Identifies the map and layout in view independently of their order in the project.
fn view_key(session: &rustgis_engine::Session) -> (u64, Option<u64>) {
    let layout = session.active_layout.and_then(|at| session.project.layouts.get(at));
    (session.map().instance_id(), layout.map(rustgis_engine::map::layout::Layout::instance_id))
}

/// Hides Model Designer when another map or layout came into view, and closes it when another
/// project was opened.
pub fn follow_view(app: &mut RustGisApp) {
    forget_old_project(app);
    if app.mb.active && app.mb.view_key != view_key(&app.session) {
        app.mb.active = false;
    }
}

#[cfg(test)]
mod tests {
    use egui::{Event, Key, Modifiers};

    use super::*;

    fn harness(app: RustGisApp) -> egui_kittest::Harness<'static, RustGisApp> {
        harness_sized(app, vec2(1300.0, 800.0))
    }

    fn harness_sized(app: RustGisApp, size: egui::Vec2) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut fonts = false;
        egui_kittest::Harness::builder().with_size(size).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let ctx = ui.ctx().clone();
                crate::chrome::shortcuts(app, &ctx);
                crate::mapview::show(app, ui);
            },
            app,
        )
    }

    fn places_model() -> RustGisApp {
        let mut app = RustGisApp::with_sample();
        app.run(
            "model.new",
            json!({"name":"Places","graph":{
                "nodes":[{"id":"i","kind":"input","x":0,"y":0,"layer":"Cities"}],"edges":[]
            }}),
        )
        .unwrap();
        app
    }

    #[test]
    fn canvas_follows_the_last_remaining_layer_after_ambiguity_ends() {
        let mut app = places_model();
        let mut second = app.session.map().clone();
        second.name = "Second".into();
        for layer in &mut second.layers {
            layer.renew_instance_id();
        }
        app.session.project.maps.push(second);
        open(&mut app, Some("Places")).unwrap();
        app.session.project.active_map = 1;
        app.run("layer.rename", json!({"layer":"Cities","name":"Other"})).unwrap();
        app.session.project.active_map = 0;
        app.run("layer.rename", json!({"layer":"Cities","name":"Towns"})).unwrap();
        assert!(save(&mut app));
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Towns"));
    }

    #[test]
    fn undoing_a_map_replacement_preserves_the_recovered_model() {
        let mut app = places_model();
        open(&mut app, Some("Places")).unwrap();
        let original = app.session.map().name.clone();
        app.run("layer.rename", json!({"layer":"Cities","name":"Towns"})).unwrap();
        follow_layer_renames(&mut app);
        app.run("map.duplicate", json!({"name":"Copy"})).unwrap();
        app.run("map.remove", json!({"name":original})).unwrap();
        follow_layer_renames(&mut app);
        for _ in 0..3 {
            app.session.run("edit.undo", &Value::Null).unwrap();
        }
        assert!(save(&mut app));
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Cities"));
    }

    #[test]
    fn replacing_a_map_after_undoing_save_is_not_a_rename() {
        let mut app = places_model();
        open(&mut app, Some("Places")).unwrap();
        app.mb.edit();
        app.mb.graph.nodes[0].layer = Some("Countries".into());
        assert!(save(&mut app));
        app.session.run("edit.undo", &Value::Null).unwrap();
        let original = app.session.map().name.clone();
        app.run("map.duplicate", json!({"name":"Copy"})).unwrap();
        app.run("map.remove", json!({"name":original})).unwrap();
        follow_layer_renames(&mut app);
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Countries"));
        app.mb.undo();
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Cities"));
    }

    #[test]
    fn a_recreated_input_follows_the_new_layer_without_rebinding_history() {
        let mut app = places_model();
        open(&mut app, Some("Places")).unwrap();
        app.mb.selected = Some("i".into());
        assert!(app.mb.delete_selected());
        let first = app.mb.add(&Add::Input, pos2(0., 0.));
        app.mb.graph.nodes[0].layer = Some("Cities".into());
        app.run("layer.remove", json!({"layer":"Cities"})).unwrap();
        follow_layer_renames(&mut app);
        assert!(app.mb.delete_selected());
        assert_eq!(app.mb.add(&Add::Input, pos2(0., 0.)), first);
        app.mb.graph.nodes[0].layer = Some("Cities".into());
        app.run("layer.rename", json!({"layer":"Rivers","name":"Cities"})).unwrap();
        follow_layer_renames(&mut app);
        app.run("layer.rename", json!({"layer":"Cities","name":"Towns"})).unwrap();
        follow_layer_renames(&mut app);
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Towns"));
        app.mb.undo();
        app.mb.undo();
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Cities"));
    }

    #[test]
    fn a_local_table_input_survives_a_temporary_namesake() {
        for name in ["People", "09001"] {
            let mut app = places_model();
            let table = rustgis_engine::data::Dataset::new("People", GeometryType::Point, vec![]);
            app.session.project.tables.push(rustgis_engine::project::Table::new(9001, table));
            open(&mut app, Some("Places")).unwrap();
            app.mb.edit();
            app.mb.graph.nodes[0].layer = Some(name.into());
            app.run("layer.rename", json!({"layer":"Rivers","name":name})).unwrap();
            follow_layer_renames(&mut app);
            app.run("layer.rename", json!({"layer":name,"name":"Streams"})).unwrap();
            app.session.project.tables.clear();
            let mark = app.session.notice_mark();
            follow_layer_renames(&mut app);
            assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some(name));
            assert!(app.session.notices_since(mark).iter().any(|n| n.text.contains("standalone table")));
        }
    }

    #[test]
    fn undoing_a_position_save_and_renames_restores_the_saved_input() {
        let mut app = places_model();
        app.run("map.duplicate", json!({"name":"Second"})).unwrap();
        app.session.project.active_map = 0;
        open(&mut app, Some("Places")).unwrap();
        app.session.project.active_map = 1;
        app.run("layer.rename", json!({"layer":"Cities","name":"Other"})).unwrap();
        app.session.project.active_map = 0;
        app.run("layer.rename", json!({"layer":"Cities","name":"Towns"})).unwrap();
        follow_layer_renames(&mut app);
        app.mb.edit();
        app.mb.graph.nodes[0].x += 24.0;
        let moved = app.mb.graph.nodes[0].x;
        for _ in 0..=UNDO_LIMIT {
            assert!(save(&mut app));
        }
        for _ in 0..UNDO_LIMIT + 3 {
            app.session.run("edit.undo", &Value::Null).unwrap();
        }
        assert!(save(&mut app));
        let node = &app.session.project.models.last().unwrap().graph.as_ref().unwrap().nodes[0];
        assert_eq!(node.layer.as_deref(), Some("Cities"));
        assert_eq!(node.x, moved);
        app.mb.undo();
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Cities"));
    }

    #[test]
    fn a_replaced_graph_cannot_redirect_a_missing_table_input() {
        let mut app = places_model();
        let table = rustgis_engine::data::Dataset::new("People", GeometryType::Point, vec![]);
        app.session.project.tables.push(rustgis_engine::project::Table::new(9001, table));
        app.session.project.models.last_mut().unwrap().graph.as_mut().unwrap().nodes[0].layer = Some("People".into());
        open(&mut app, Some("Places")).unwrap();
        app.run("table.remove", json!({"table":9001})).unwrap();
        follow_layer_renames(&mut app);
        app.run("layer.rename", json!({"layer":"Rivers","name":"People"})).unwrap();
        follow_layer_renames(&mut app);
        let mut replacement = app.mb.saved.clone();
        replacement.nodes[0].x += 12.0;
        app.session.run("model.save", &json!({"name":"Places","graph":replacement})).unwrap();
        app.run("layer.rename", json!({"layer":"People","name":"Streams"})).unwrap();
        let mark = app.session.notice_mark();
        follow_layer_renames(&mut app);
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("People"));
        assert!(app.session.notices_since(mark).iter().any(|n| n.text.contains("standalone table")));
    }

    #[test]
    fn a_saved_rename_survives_table_removal_and_two_layer_renames() {
        let mut app = places_model();
        let table = rustgis_engine::data::Dataset::new("People", GeometryType::Point, vec![]);
        app.session.project.tables.push(rustgis_engine::project::Table::new(9001, table));
        app.session.project.models.last_mut().unwrap().graph.as_mut().unwrap().nodes[0].layer = Some("People".into());
        open(&mut app, Some("Places")).unwrap();
        app.run("table.remove", json!({"table":9001})).unwrap();
        app.run("layer.rename", json!({"layer":"Rivers","name":"People"})).unwrap();
        app.run("layer.rename", json!({"layer":"People","name":"Streams"})).unwrap();
        follow_layer_renames(&mut app);
        assert!(save(&mut app));
        assert_eq!(app.session.project.models.last().unwrap().graph.as_ref().unwrap().nodes[0].layer.as_deref(), Some("Streams"));
    }

    #[test]
    fn a_temporarily_free_destination_preserves_the_engine_rename() {
        let mut app = places_model();
        app.run("map.duplicate", json!({"name":"Second"})).unwrap();
        app.session.project.active_map = 1;
        app.run("layer.rename", json!({"layer":"Cities","name":"Towns"})).unwrap();
        app.session.project.active_map = 0;
        open(&mut app, Some("Places")).unwrap();
        app.mb.edit();
        app.mb.graph.nodes[0].x += 24.0;
        app.session.project.active_map = 1;
        app.run("layer.rename", json!({"layer":"Towns","name":"Temporary"})).unwrap();
        app.session.project.active_map = 0;
        app.run("layer.rename", json!({"layer":"Cities","name":"Towns"})).unwrap();
        app.session.project.active_map = 1;
        app.run("layer.rename", json!({"layer":"Temporary","name":"Towns"})).unwrap();
        app.session.project.active_map = 0;
        assert_eq!(app.session.project.models.last().unwrap().graph.as_ref().unwrap().nodes[0].layer.as_deref(), Some("Towns"));
        assert!(save(&mut app));
        assert_eq!(app.session.project.models.last().unwrap().graph.as_ref().unwrap().nodes[0].layer.as_deref(), Some("Towns"));
        app.mb.undo();
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Towns"));
        app.session.project.active_map = 1;
        run_model(&mut app);
        assert!(app.mb.running.is_empty());
        assert!(app.mb.log.iter().any(|(line, _)| line.contains("Several maps") && line.contains("Towns")));
        let table = rustgis_engine::data::Dataset::new("Towns", GeometryType::Point, vec![]);
        app.session.project.tables.push(rustgis_engine::project::Table::new(9001, table));
        run_model(&mut app);
        assert!(app.mb.running.is_empty());
        assert!(app.mb.log.iter().any(|(line, _)| line.contains("standalone table")));
        app.mb.log.clear();
        pick_input(&mut app, 0, "Towns".into());
        assert!(app.mb.log.iter().any(|(line, _)| line.contains("standalone table")));
        assert!(matches!(app.mb.missing_nodes.renamed.get(&app.mb.graph.nodes[0].id), Some(RenamedInput::Automatic(_))));
        app.run("table.remove", json!({"table":9001})).unwrap();
        follow_layer_renames(&mut app);
        pick_input(&mut app, 0, "Towns".into());
        let (map, layer) = selected_layer(&app, "Towns").unwrap();
        assert_eq!(app.mb.missing_nodes.renamed.get(&app.mb.graph.nodes[0].id), Some(&RenamedInput::Selected(map, layer)));
        app.session.project.active_map = 0;
        run_model(&mut app);
        assert!(app.mb.log.iter().any(|(line, _)| line.contains("Several maps")));
    }

    #[test]
    fn importing_a_table_before_a_rename_keeps_the_canvas_choice_after_an_external_save() {
        let mut app = places_model();
        open(&mut app, Some("Places")).unwrap();
        app.mb.edit();
        app.mb.graph.nodes[0].x += 24.0;
        let table = rustgis_engine::data::Dataset::new("Cities", GeometryType::Point, vec![]);
        app.session.project.tables.push(rustgis_engine::project::Table::new(9001, table));
        app.run("layer.rename", json!({"layer":"Cities","name":"Towns"})).unwrap();
        assert_eq!(app.session.project.models.last().unwrap().graph.as_ref().unwrap().nodes[0].layer.as_deref(), Some("Cities"));
        let mut graph = app.mb.saved.clone();
        graph.nodes[0].layer = Some("Towns".into());
        app.session.run("model.save", &json!({"name":"Places","graph":graph})).unwrap();
        let mark = app.session.notice_mark();
        follow_layer_renames(&mut app);
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Cities"));
        assert!(app.session.notices_since(mark).iter().any(|n| n.text.contains("standalone table")));
        app.mb.undo();
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Cities"));
    }

    #[test]
    fn importing_a_table_after_a_rename_does_not_revert_the_saved_input() {
        let mut app = places_model();
        open(&mut app, Some("Places")).unwrap();
        app.mb.edit();
        app.mb.graph.nodes[0].x += 24.0;
        app.run("layer.rename", json!({"layer":"Cities","name":"Towns"})).unwrap();
        let table = rustgis_engine::data::Dataset::new("Cities", GeometryType::Point, vec![]);
        app.session.project.tables.push(rustgis_engine::project::Table::new(9001, table));
        follow_layer_renames(&mut app);
        assert!(save(&mut app));
        assert_eq!(app.session.project.models.last().unwrap().graph.as_ref().unwrap().nodes[0].layer.as_deref(), Some("Towns"));
        app.mb.undo();
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Towns"));
    }

    #[test]
    fn independent_model_save_cannot_confirm_a_rename_on_another_map() {
        let mut app = places_model();
        app.run("map.duplicate", json!({"name":"Second"})).unwrap();
        app.session.project.active_map = 0;
        app.run("layer.rename", json!({"layer":"Rivers","name":"Towns"})).unwrap();
        open(&mut app, Some("Places")).unwrap();
        app.mb.edit();
        app.mb.graph.nodes[0].x += 24.0;
        app.session.project.active_map = 1;
        app.run("layer.rename", json!({"layer":"Cities","name":"Towns"})).unwrap();
        let mut graph = app.mb.saved.clone();
        graph.nodes[0].layer = Some("Towns".into());
        app.session.run("model.save", &json!({"name":"Places","graph":graph})).unwrap();
        app.session.project.active_map = 0;
        follow_layer_renames(&mut app);
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Cities"));
        assert!(!save(&mut app));
        assert_eq!(app.session.project.models.last().unwrap().graph.as_ref().unwrap().nodes[0].layer.as_deref(), Some("Towns"));
        app.mb.undo();
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Cities"));
    }

    #[test]
    fn independent_model_save_cannot_confirm_an_ambiguous_table_rename() {
        let mut app = places_model();
        let table = rustgis_engine::data::Dataset::new("People", GeometryType::Point, vec![]);
        app.session.project.tables.push(rustgis_engine::project::Table::new(9001, table));
        app.session.project.models.last_mut().unwrap().graph.as_mut().unwrap().nodes[0].layer = Some("People".into());
        open(&mut app, Some("Places")).unwrap();
        app.mb.edit();
        app.mb.graph.nodes[0].x += 24.0;
        app.run("layer.rename", json!({"layer":"Rivers","name":"People"})).unwrap();
        follow_layer_renames(&mut app);
        app.run("layer.rename", json!({"layer":"People","name":"Streams"})).unwrap();
        let mut graph = app.mb.saved.clone();
        graph.nodes[0].layer = Some("Streams".into());
        app.session.run("model.save", &json!({"name":"Places","graph":graph})).unwrap();
        let mark = app.session.notice_mark();
        follow_layer_renames(&mut app);
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("People"));
        assert_eq!(app.mb.saved.nodes[0].layer.as_deref(), Some("People"));
        assert!(app.session.notices_since(mark).iter().any(|n| n.text.contains("standalone table")));
        app.mb.undo();
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("People"));
    }

    #[test]
    fn table_removal_between_renames_keeps_the_canvas_choice_and_history() {
        let mut app = places_model();
        let table = rustgis_engine::data::Dataset::new("People", GeometryType::Point, vec![]);
        app.session.project.tables.push(rustgis_engine::project::Table::new(9001, table));
        open(&mut app, Some("Places")).unwrap();
        app.mb.edit();
        app.mb.graph.nodes[0].layer = Some("People".into());
        app.mb.edit();
        app.mb.graph.nodes[0].x += 24.0;
        app.run("layer.rename", json!({"layer":"Rivers","name":"People"})).unwrap();
        follow_layer_renames(&mut app);
        app.run("table.remove", json!({"table":9001})).unwrap();
        follow_layer_renames(&mut app);
        // A fresh input selected after removal has no table binding.
        app.mb.add(&Add::Input, pos2(0., 0.));
        app.mb.graph.nodes[1].layer = Some("People".into());
        app.run("layer.rename", json!({"layer":"People","name":"Streams"})).unwrap();
        let mark = app.session.notice_mark();
        follow_layer_renames(&mut app);
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("People"));
        assert_eq!(app.mb.graph.nodes[1].layer.as_deref(), Some("Streams"));
        assert_eq!(app.session.notices_since(mark).iter().filter(|n| n.text.contains("standalone table")).count(), 1);
        app.mb.undo();
        app.mb.undo();
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("People"));
    }

    #[test]
    fn a_duplicate_keeps_a_missing_table_until_the_layer_is_explicitly_selected() {
        let mut app = places_model();
        let table = rustgis_engine::data::Dataset::new("People", GeometryType::Point, vec![]);
        app.session.project.tables.push(rustgis_engine::project::Table::new(9001, table));
        open(&mut app, Some("Places")).unwrap();
        pick_input(&mut app, 0, "People".into());
        app.run("table.remove", json!({"table":9001})).unwrap();
        follow_layer_renames(&mut app);
        app.run("layer.rename", json!({"layer":"Rivers","name":"People"})).unwrap();
        let mark = app.session.notice_mark();
        follow_layer_renames(&mut app);
        assert!(app.session.notices_since(mark).iter().any(|n| n.text.contains("standalone table")));
        app.mb.selected = Some("i".into());
        assert!(app.mb.duplicate_selected());
        pick_input(&mut app, 0, "People".into());
        app.run("layer.rename", json!({"layer":"People","name":"Streams"})).unwrap();
        follow_layer_renames(&mut app);
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Streams"));
        assert_eq!(app.mb.graph.nodes[1].layer.as_deref(), Some("People"));
        app.mb.undo();
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("People"));
    }

    #[test]
    fn two_renames_between_refreshes_warn_only_for_a_newly_hidden_table() {
        for already_hidden in [false, true] {
            let mut app = places_model();
            let table = rustgis_engine::data::Dataset::new("People", GeometryType::Point, vec![]);
            app.session.project.tables.push(rustgis_engine::project::Table::new(9001, table));
            if already_hidden {
                app.run("layer.rename", json!({"layer":"Lakes","name":"People"})).unwrap();
            }
            open(&mut app, Some("Places")).unwrap();
            app.mb.edit();
            app.mb.graph.nodes[0].layer = Some("People".into());
            for layer in ["Rivers", "Countries"] {
                app.run("layer.rename", json!({"layer":layer,"name":"People"})).unwrap();
            }
            let mark = app.session.notice_mark();
            follow_layer_renames(&mut app);
            let notices = app.session.notices_since(mark);
            assert_eq!(notices.iter().filter(|n| n.text.contains("standalone table")).count(), usize::from(!already_hidden));
        }
    }

    #[test]
    fn a_local_input_warns_when_a_rename_exposes_a_namesake_table() {
        let mut app = places_model();
        let table = rustgis_engine::data::Dataset::new("Rivers", GeometryType::Point, vec![]);
        app.session.project.tables.push(rustgis_engine::project::Table::new(9001, table));
        open(&mut app, Some("Places")).unwrap();
        app.mb.edit();
        app.mb.graph.nodes[0].layer = Some("Rivers".into());
        let mark = app.session.notice_mark();
        app.run("layer.rename", json!({"layer":"Rivers","name":"Streams"})).unwrap();
        follow_layer_renames(&mut app);
        assert!(app.session.notices_since(mark).iter().any(|n| n.text.contains("Rivers") && n.text.contains("standalone table")));
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Rivers"));

        // Two renames while hidden. Rivers occurs in several snapshots.
        app.mb.edit();
        app.mb.edit();
        app.mb.graph.nodes[0].layer = Some("Lakes".into());
        let lakes = rustgis_engine::data::Dataset::new("Lakes", GeometryType::Point, vec![]);
        app.session.project.tables.push(rustgis_engine::project::Table::new(9002, lakes));
        app.run("layer.rename", json!({"layer":"Streams","name":"Rivers"})).unwrap();
        app.run("layer.rename", json!({"layer":"Lakes","name":"Ponds"})).unwrap();
        let mark = app.session.notice_mark();
        follow_layer_renames(&mut app);
        let notices = app.session.notices_since(mark);
        assert_eq!(notices.len(), 1);
        assert!(notices[0].text.contains("2 model input names"));
    }

    #[test]
    fn undoing_removal_lets_the_designer_run_with_the_restored_layer() {
        let mut app = renamed_buffer(false);
        let ctx = egui::Context::default();
        let frame = |app: &mut RustGisApp| {
            ctx.run_ui(Default::default(), |ui| show(app, ui)).textures_delta.clear();
        };
        frame(&mut app);
        app.run("layer.remove", json!({"layer":"Towns"})).unwrap();
        frame(&mut app);
        app.session.run("edit.undo", &Value::Null).unwrap();
        frame(&mut app);
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Towns"));
        run_model(&mut app);
        assert!(app.mb.log.iter().any(|(line, _)| line.starts_with("Run finished.")), "{:?}", app.mb.log);
    }

    #[test]
    fn project_undo_restores_removed_input_before_canvas_save() {
        let mut app = places_model();
        open(&mut app, Some("Places")).unwrap();
        app.run("layer.rename", json!({"layer":"Cities","name":"Towns"})).unwrap();
        follow_layer_renames(&mut app);
        app.run("layer.remove", json!({"layer":"Towns"})).unwrap();
        follow_layer_renames(&mut app);
        app.session.run("edit.undo", &Value::Null).unwrap();
        app.session.run("edit.undo", &Value::Null).unwrap();
        assert!(save(&mut app));
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Cities"));
        assert_eq!(app.session.project.models.last().unwrap().graph.as_ref().unwrap().nodes[0].layer.as_deref(), Some("Cities"));
    }

    #[test]
    fn canvas_undo_never_guesses_between_namesakes_after_map_removal() {
        let mut app = places_model();
        let mut second = app.session.map().clone();
        second.name = "Second".into();
        for layer in &mut second.layers {
            layer.renew_instance_id();
        }
        app.session.project.maps.push(second);
        open(&mut app, Some("Places")).unwrap();
        app.mb.edit();
        app.mb.graph.nodes[0].layer = Some("Countries".into());
        assert!(save(&mut app));
        app.session.project.active_map = 1;
        app.run("layer.rename", json!({"layer":"Cities","name":"Towns"})).unwrap();
        app.session.project.maps.remove(0);
        app.session.project.active_map = 0;
        follow_layer_renames(&mut app);
        app.mb.undo();
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Cities"));
    }

    #[test]
    fn canvas_undo_keeps_an_unresolved_name_after_an_intermediate_refresh() {
        let mut app = places_model();
        let original = app.session.map().name.clone();
        app.run("map.duplicate", json!({"name":"Copy"})).unwrap();
        app.run("map.activate", json!({"name":original})).unwrap();
        open(&mut app, Some("Places")).unwrap();
        app.mb.edit();
        app.mb.graph.nodes[0].layer = Some("Countries".into());
        assert!(save(&mut app));
        app.run("map.remove", json!({"name":original})).unwrap();
        follow_layer_renames(&mut app);
        app.run("layer.rename", json!({"layer":"Cities","name":"Towns"})).unwrap();
        follow_layer_renames(&mut app);
        app.mb.undo();
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Cities"));
    }

    #[test]
    fn saving_after_map_replacement_keeps_the_saved_input_on_both_copies() {
        let mut app = places_model();
        app.session.project.models.last_mut().unwrap().graph.as_mut().unwrap().nodes[0].layer = Some(" Cities ".into());
        let original = app.session.map().name.clone();
        open(&mut app, Some("Places")).unwrap();
        let original_x = app.mb.graph.nodes[0].x;
        app.mb.edit();
        app.mb.graph.nodes[0].x += 24.0;
        app.run("layer.rename", json!({"layer":"Cities","name":"Towns"})).unwrap();
        for name in ["First", "Second"] {
            app.run("map.duplicate", json!({"name":name})).unwrap();
        }
        app.run("map.remove", json!({"name":original})).unwrap();
        assert!(save(&mut app));
        assert_eq!(app.session.project.models.last().unwrap().graph.as_ref().unwrap().nodes[0].layer.as_deref(), Some("Towns"));
        app.mb.undo();
        assert_eq!(app.mb.graph.nodes[0].x, original_x);
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Towns"));
    }

    #[test]
    fn undoing_map_replacement_ignores_a_namesake_on_another_map() {
        let mut app = places_model();
        let original = app.session.map().name.clone();
        app.run("map.duplicate", json!({"name":"Other"})).unwrap();
        app.run("map.activate", json!({"name":"Other"})).unwrap();
        app.run("layer.rename", json!({"layer":"Cities","name":"Towns"})).unwrap();
        open(&mut app, Some("Places")).unwrap();
        app.run("layer.rename", json!({"layer":"Towns","name":"Elsewhere"})).unwrap();
        app.session.project.active_map = 0;
        app.run("layer.rename", json!({"layer":"Cities","name":"Towns"})).unwrap();
        follow_layer_renames(&mut app);
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Towns"));
        app.run("map.duplicate", json!({"name":"Copy"})).unwrap();
        app.run("map.remove", json!({"name":original})).unwrap();
        follow_layer_renames(&mut app);
        for _ in 0..4 {
            app.session.run("edit.undo", &Value::Null).unwrap();
        }
        app.session.project.active_map = 0;
        assert!(save(&mut app));
        assert_eq!(app.session.project.models.last().unwrap().graph.as_ref().unwrap().nodes[0].layer.as_deref(), Some("Cities"));
    }

    #[test]
    fn canvas_history_follows_renames_across_saves() {
        let mut app = places_model();
        open(&mut app, Some("Places")).unwrap();
        app.mb.edit();
        app.mb.graph.nodes[0].layer = Some("Countries".into());
        app.run("layer.rename", json!({"layer":"Cities","name":"Towns"})).unwrap();
        assert!(save(&mut app));
        app.session.run("edit.undo", &Value::Null).unwrap();
        app.session.run("edit.undo", &Value::Null).unwrap();
        follow_layer_renames(&mut app);
        app.mb.undo();
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Cities"));
        app.mb.redo();
        assert!(save(&mut app));
        app.run("layer.rename", json!({"layer":"Cities","name":"Places layer"})).unwrap();
        follow_layer_renames(&mut app);
        app.mb.undo();
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Places layer"));
    }

    #[test]
    fn a_clean_canvas_follows_layer_rename_and_project_undo() {
        let mut app = places_model();
        open(&mut app, Some("Places")).unwrap();
        app.mb.status.insert("i".into(), Status::Done);
        app.run("layer.rename", json!({"layer":"Rivers","name":"Streams"})).unwrap();
        follow_layer_renames(&mut app);
        assert_eq!(app.mb.status.get("i"), Some(&Status::Done));
        app.run("layer.rename", json!({"layer":"Cities","name":"Towns"})).unwrap();
        follow_layer_renames(&mut app);
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Towns"));
        assert!(app.mb.status.is_empty());
        assert!(!app.mb.dirty());
        app.session.run("edit.undo", &Value::Null).unwrap();
        follow_layer_renames(&mut app);
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Cities"));
        assert!(!app.mb.dirty());
    }

    #[test]
    fn undoing_a_model_save_does_not_rewrite_canvas_history() {
        let mut app = places_model();
        open(&mut app, Some("Places")).unwrap();
        app.mb.edit();
        app.mb.graph.nodes[0].layer = Some("Countries".into());
        assert!(save(&mut app));
        app.session.run("edit.undo", &Value::Null).unwrap();
        follow_layer_renames(&mut app);
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Countries"));
        app.session.run("edit.redo", &Value::Null).unwrap();
        follow_layer_renames(&mut app);
        app.mb.undo();
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Cities"));
    }

    #[test]
    fn saving_an_open_model_keeps_layer_renames_and_canvas_edits() {
        let mut app = RustGisApp::with_sample();
        app.run(
            "model.new",
            json!({"name":"Places","graph":{
                "nodes":[
                    {"id":"a","kind":"input","x":0,"y":0,"layer":" Cities "},
                    {"id":"b","kind":"input","x":0,"y":100,"layer":"Cities"}
                ],"edges":[]
            }}),
        )
        .unwrap();
        open(&mut app, Some("Places")).unwrap();
        app.mb.edit();
        app.mb.graph.nodes[0].x = 70.0;
        app.mb.graph.nodes[0].layer = Some("CITIES".into());
        app.mb.graph.nodes[1].layer = Some("Countries".into());
        app.mb.active = false;
        app.run("layer.rename", json!({"layer":"Cities","name":"Towns"})).unwrap();
        open(&mut app, Some("Places")).unwrap();
        assert!(save(&mut app));
        let saved = app.session.project.models.iter().find(|m| m.name == "Places").unwrap().graph.as_ref().unwrap();
        assert_eq!(saved.nodes[0].layer.as_deref(), Some("Towns"));
        assert_eq!(saved.nodes[0].x, 70.0);
        assert_eq!(saved.nodes[1].layer.as_deref(), Some("Countries"));
        app.mb.undo();
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Towns"));
        assert_eq!(app.mb.graph.nodes[1].layer.as_deref(), Some("Towns"));
        app.mb.redo();
        assert_eq!(app.mb.graph.nodes[1].layer.as_deref(), Some("Countries"));
    }

    #[test]
    fn forty_saved_models_stay_reachable_in_the_open_menu() {
        use egui_kittest::kittest::Queryable;

        let mut app = RustGisApp::with_sample();
        app.run("ui.modelDesigner", Value::Null).unwrap();
        app.session.project.models = (0..40)
            .map(|i| rustgis_engine::project::Model {
                name: format!("Saved {i:02}"),
                graph: Some(ModelGraph::default()),
                ..Default::default()
            })
            .collect();
        let mut h = harness_sized(app, vec2(1280.0, 720.0));
        h.run_steps(2);
        let open = |h: &mut egui_kittest::Harness<'_, RustGisApp>| {
            h.get_by_label("Open").click();
            h.run_steps(4);
            assert!(h.query_by_label("Saved 00").is_some(), "the Open menu opens");
        };

        open(&mut h);
        h.get_by_label("Saved 39").scroll_to_me();
        h.run_steps(3);
        let last = h.get_by_label("Saved 39").rect();
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 720.0));
        assert!(window.contains_rect(last), "the last model is reachable within the window: {last:?}");

        let bar = egui::pos2(last.max.x + 7.0, last.center().y);
        h.event(egui::Event::PointerMoved(bar));
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton {
                pos: bar,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            h.run();
        }
        h.run_steps(2);
        assert!(h.query_by_label("Saved 39").is_some(), "a scroll bar click keeps the Open menu open");

        let outside = egui::pos2(1275.0, 715.0);
        h.event(egui::Event::PointerMoved(outside));
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton {
                pos: outside,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            h.run();
        }
        h.run_steps(2);
        assert!(h.query_by_label("Saved 39").is_none(), "a click outside closes the Open menu");

        open(&mut h);
        h.get_by_label("Saved 39").scroll_to_me();
        h.run();
        h.get_by_label("Saved 39").click();
        h.run_steps(2);
        assert_eq!(h.state().mb.saved_as.as_deref(), Some("Saved 39"), "the last model can be picked");
        assert!(h.query_by_label("Saved 38").is_none(), "picking a model closes the Open menu");
    }

    #[test]
    fn a_model_result_refreshes_a_project_opened_since_the_canvas() {
        let mut app = RustGisApp::with_sample();
        app.run("ui.modelDesigner", Value::Null).unwrap();
        app.mb.add(&Add::Input, pos2(0.0, 0.0));
        app.run("project.new", Value::Null).unwrap();
        let opened = app.session.project_starts;
        import_path(&mut app, "/does/not/matter.model.json");
        assert_eq!(app.mb.project, opened, "the canvas follows the project the picker landed in");
        assert!(app.mb.graph.nodes.is_empty(), "the old project's graph is gone");
    }

    #[test]
    fn a_failed_save_keeps_the_import_question_and_queue() {
        let mut app = RustGisApp::with_sample();
        app.run("ui.modelDesigner", Value::Null).unwrap();
        app.mb.add(&Add::Input, pos2(0.0, 0.0));
        app.mb.name = "x".repeat(300);
        import_path(&mut app, "/first.model.json");
        import_path(&mut app, "/second.model.json");
        let pending = app.mb.confirm.clone().expect("the first import asks");
        answer_confirm(&mut app, 1, pending);
        match &app.mb.confirm {
            Some(Pending::Import(path)) => assert_eq!(path, "/first.model.json"),
            other => panic!("expected the first import to remain asked, got {other:?}"),
        }
        assert_eq!(app.mb.queued_imports, ["/second.model.json"]);
    }

    #[test]
    fn a_project_change_reports_model_imports_it_drops() {
        let mut app = RustGisApp::with_sample();
        app.run("ui.modelDesigner", Value::Null).unwrap();
        app.mb.add(&Add::Input, pos2(0.0, 0.0));
        import_path(&mut app, "/first.model.json");
        import_path(&mut app, "/second.model.json");
        let mark = app.session.notice_mark();
        app.run("project.new", Value::Null).unwrap();
        follow_view(&mut app);
        let notices = app.session.notices_since(mark);
        assert!(notices.iter().any(|notice| notice.text.contains("model files picked before another project opened")), "{notices:?}");
        assert!(app.mb.queued_imports.is_empty() && app.mb.confirm.is_none());
    }

    #[test]
    fn a_second_model_result_waits_for_the_first_confirmation() {
        let mut app = RustGisApp::with_sample();
        app.run("ui.modelDesigner", Value::Null).unwrap();
        app.mb.add(&Add::Input, pos2(0.0, 0.0));
        import_path(&mut app, "/first.model.json");
        import_path(&mut app, "/second.model.json");
        assert_eq!(app.mb.queued_imports, ["/second.model.json"]);
        match &app.mb.confirm {
            Some(Pending::Import(path)) => assert_eq!(path, "/first.model.json"),
            other => panic!("expected the first import's confirmation, got {other:?}"),
        }
        // Answering the first lets the queued picker be handled; it asks for the same edits still.
        app.mb.confirm = None;
        follow_queued_import(&mut app);
        match &app.mb.confirm {
            Some(Pending::Import(path)) => assert_eq!(path, "/second.model.json"),
            other => panic!("expected the queued import's confirmation, got {other:?}"),
        }
    }

    #[test]
    fn importing_a_model_asks_before_dropping_canvas_edits() {
        let mut app = RustGisApp::with_sample();
        app.run("ui.modelDesigner", Value::Null).unwrap();
        app.mb.add(&Add::Input, pos2(0.0, 0.0));
        app.mb.active = false;
        assert!(app.mb.dirty() && !app.mb.graph.nodes.is_empty());
        assert!(!app.mb.shown());
        import_path(&mut app, "/does/not/matter.model.json");
        assert!(app.mb.shown(), "the canvas comes forward so its discard prompt is visible");
        assert!(matches!(app.mb.confirm, Some(Pending::Import(_))), "{:?}", app.mb.confirm);
    }

    #[test]
    fn importing_into_a_dirty_empty_canvas_asks_and_shows_the_designer() {
        let mut app = RustGisApp::with_sample();
        app.run("ui.modelDesigner", Value::Null).unwrap();
        app.mb.add(&Add::Input, pos2(0.0, 0.0));
        app.mb.saved = app.mb.graph.clone();
        app.mb.graph.nodes.clear();
        app.mb.graph.edges.clear();
        app.mb.active = false;
        assert!(app.mb.dirty() && app.mb.graph.nodes.is_empty() && !app.mb.shown());
        import_path(&mut app, "/does/not/matter.model.json");
        assert!(app.mb.shown(), "the hidden canvas comes forward for its discard prompt");
        assert!(matches!(app.mb.confirm, Some(Pending::Import(_))), "{:?}", app.mb.confirm);
    }

    #[test]
    fn importing_into_a_closed_dirty_canvas_does_not_leave_a_hidden_prompt() {
        let mut app = RustGisApp::with_sample();
        app.run("ui.modelDesigner", Value::Null).unwrap();
        app.mb.add(&Add::Input, pos2(0.0, 0.0));
        app.mb.open = false;
        app.mb.active = false;
        app.mb.saved_as = Some("Saved".into());
        app.mb.name = "Renamed".into();
        assert!(app.mb.dirty());
        import_path(&mut app, "/does/not/matter.model.json");
        assert!(app.mb.confirm.is_none(), "{:?}", app.mb.confirm);
    }

    fn finish_model_run(app: &mut RustGisApp) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while crate::readjob::land(app) {
            assert!(std::time::Instant::now() < end, "the model never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy polling for model completion
        }
    }

    fn renamed_buffer(duplicate_first: bool) -> RustGisApp {
        let mut app = places_model();
        // Exercise both first-match orders, independent of sample layer order.
        app.session.map_mut().layers.sort_by_key(|l| (l.name == "Rivers") != duplicate_first);
        open(&mut app, Some("Places")).unwrap();
        let input = app.mb.graph.nodes[0].id.clone();
        let buffer = app.mb.add(&Add::Tool("buffer"), pos2(220.0, 0.0));
        app.mb.connect(&input, &buffer, "input", false).unwrap();
        keep_result(&mut app.mb, &buffer);
        app.run("layer.rename", json!({"layer":"Cities","name":"Towns"})).unwrap();
        app
    }

    #[test]
    fn picking_a_different_duplicate_keeps_the_current_input() {
        let mut app = places_model();
        open(&mut app, Some("Places")).unwrap();
        for name in ["Rivers", "Countries"] {
            app.run("layer.rename", json!({"layer":name,"name":"Towns"})).unwrap();
        }
        pick_input(&mut app, 0, "Towns".into());
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Cities"));
        assert!(app.mb.log.iter().any(|(line, _)| line.contains("unique layer")));
    }

    #[test]
    fn picking_a_name_shared_with_a_table_keeps_the_current_input() {
        let mut app = places_model();
        let table = rustgis_engine::data::Dataset::new("Rivers", GeometryType::Point, vec![]);
        app.session.project.tables.push(rustgis_engine::project::Table::new(9001, table));
        open(&mut app, Some("Places")).unwrap();
        pick_input(&mut app, 0, "Rivers".into());
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Cities"));
        assert!(app.mb.log.iter().any(|(line, _)| line.contains("standalone table")), "{:?}", app.mb.log);
    }

    #[test]
    fn a_renamed_input_remembers_a_loss_from_an_earlier_refresh() {
        let mut app = renamed_buffer(false);
        follow_layer_renames(&mut app);
        app.run("layer.remove", json!({"layer":"Towns"})).unwrap();
        follow_layer_renames(&mut app);
        app.run("layer.rename", json!({"layer":"Rivers","name":"Towns"})).unwrap();
        app.run("layer.rename", json!({"layer":"Towns","name":"Streams"})).unwrap();
        follow_layer_renames(&mut app);
        run_model(&mut app);
        assert!(app.mb.log.iter().any(|(line, _)| line.contains("selected layer changed")), "{:?}", app.mb.log);
    }

    #[test]
    fn a_surviving_namesake_cannot_take_over_a_renamed_input() {
        let mut app = renamed_buffer(false);
        follow_layer_renames(&mut app);
        let id = app.session.map().layer_by_name("Towns").unwrap().id;
        app.run("layer.rename", json!({"layer":"Rivers","name":"Towns"})).unwrap();
        app.run("layer.rename", json!({"layer":id,"name":"Places"})).unwrap();
        follow_layer_renames(&mut app);
        run_model(&mut app);
        assert!(app.mb.log.iter().any(|(line, _)| line.contains("selected layer changed")), "{:?}", app.mb.log);
    }

    #[test]
    fn renamed_input_lost_before_refresh_requires_reselection() {
        let mut app = renamed_buffer(false);
        app.run("layer.remove", json!({"layer":"Towns"})).unwrap();
        app.run("layer.rename", json!({"layer":"Rivers","name":"Towns"})).unwrap();
        follow_layer_renames(&mut app);
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Towns"));
        run_model(&mut app);
        assert!(app.mb.log.iter().any(|(line, _)| line.contains("selected layer changed")), "{:?}", app.mb.log);
        pick_input(&mut app, 0, "Towns".into());
        run_model(&mut app);
        assert!(app.mb.log.iter().any(|(line, _)| line.starts_with("Run finished.")));
    }

    #[test]
    fn a_steps_only_rename_remains_dirty_until_saved() {
        let mut app = RustGisApp::with_sample();
        app.run("model.new", json!({"name":"Old","steps":[{"tool":"buffer","params":{"input":"Cities","distance":5}}]})).unwrap();
        open(&mut app, Some("Old")).unwrap();
        app.run("layer.rename", json!({"layer":"Cities","name":"Towns"})).unwrap();
        follow_layer_renames(&mut app);
        assert!(app.mb.dirty());
        assert_eq!(input_choices(&app.mb.saved).next().unwrap().1, Some("Cities"));
        assert!(save(&mut app));
        load_saved(&mut app, "Old").unwrap();
        assert_eq!(input_choices(&app.mb.graph).next().unwrap().1, Some("Towns"));
        assert!(!app.mb.dirty());
    }

    #[test]
    fn renamed_input_rejects_a_same_map_duplicate_before_run() {
        let mut app = renamed_buffer(true);
        app.run("layer.rename", json!({"layer":"Rivers","name":"Towns"})).unwrap();
        follow_layer_renames(&mut app);
        assert_eq!(app.mb.graph.nodes[0].layer.as_deref(), Some("Towns"));
        let layers = app.session.map().layers.len();
        run_model(&mut app);
        assert!(app.mb.log.iter().any(|(line, _)| line.contains("unique layer")), "{:?}", app.mb.log);
        assert_eq!(app.session.map().layers.len(), layers);
    }

    #[test]
    fn renamed_input_rejects_a_same_map_duplicate_at_landing() {
        let mut app = renamed_buffer(false);
        follow_layer_renames(&mut app);
        app.reads_off_frame = true;
        run_model(&mut app);
        assert!(app.mb.waiting);
        app.session.run("layer.rename", &json!({"layer":"Rivers","name":"Towns"})).unwrap();
        let layers = app.session.map().layers.len();
        finish_model_run(&mut app);
        assert!(app.mb.log.iter().any(|(line, _)| line.contains("model input changed")), "{:?}", app.mb.log);
        assert_eq!(app.session.map().layers.len(), layers);
    }

    #[test]
    fn renamed_inputs_reject_a_replacement_before_run_and_at_landing() {
        let mut app = renamed_buffer(false);
        follow_layer_renames(&mut app);
        let replace = |app: &mut RustGisApp, source: &str| {
            app.session.run("layer.remove", &json!({"layer":"Towns"})).unwrap();
            app.session.run("layer.rename", &json!({"layer":source,"name":"Towns"})).unwrap();
        };
        replace(&mut app, "Rivers");
        follow_layer_renames(&mut app);
        run_model(&mut app);
        assert!(app.mb.log.iter().any(|(line, _)| line.contains("selected layer changed")), "{:?}", app.mb.log);
        pick_input(&mut app, 0, "Towns".into());
        app.reads_off_frame = true;
        run_model(&mut app);
        assert!(app.mb.waiting);
        replace(&mut app, "Countries");
        let layers = app.session.map().layers.len();
        finish_model_run(&mut app);
        assert_eq!(app.session.map().layers.len(), layers);
        assert!(app.mb.log.iter().any(|(line, _)| line.contains("model input changed")), "{:?}", app.mb.log);
    }

    /// A model built on the canvas runs: its tools in flow order, the intermediate result
    /// dropped, the output named; the nodes show how they fared.
    #[test]
    fn a_model_drawn_on_the_canvas_runs_and_saves() {
        let mut app = RustGisApp::with_sample();
        app.run("ui.modelDesigner", Value::Null).unwrap();
        assert!(app.mb.shown());
        let input = app.mb.add(&Add::Input, pos2(0.0, 0.0));
        app.mb.graph.nodes.iter_mut().find(|n| n.id == input).unwrap().layer = Some("Cities".into());
        let buffer = app.mb.add(&Add::Tool("buffer"), pos2(220.0, 0.0));
        let dissolve = app.mb.add(&Add::Tool("dissolve"), pos2(440.0, 0.0));
        app.mb.connect(&input, &buffer, "input", false).unwrap();
        app.mb.connect(&buffer, &dissolve, "input", false).unwrap();
        assert_eq!(app.mb.connect(&dissolve, &buffer, "input", false), Err("That connection would create a loop."));
        keep_result(&mut app.mb, &dissolve);
        let out = app.mb.graph.nodes.iter().find(|n| n.kind == ModelNodeKind::Output).unwrap().clone();
        assert_eq!(out.name.as_deref(), Some("Dissolve"));
        assert!(model::validate(&app.session, &app.mb.graph).is_empty());

        let layers = app.session.map().layers.len();
        run_model(&mut app);
        assert!(app.session.map().layer_by_name("Dissolve").is_some(), "{:?}", app.mb.log);
        assert_eq!(app.session.map().layers.len(), layers + 1);
        assert!(app.mb.graph.nodes.iter().all(|n| app.mb.status.get(&n.id) == Some(&Status::Done)));

        // On the desktop its tools run on a thread of their own: the canvas says so until it lands.
        app.reads_off_frame = true;
        run_model(&mut app);
        assert_eq!(app.mb.log, vec![("Running…".to_string(), LogKind::Info)]);
        assert!(app.mb.status.is_empty());
        assert_eq!(app.session.map().layers.len(), layers + 1, "nothing added before it lands");
        // A node moved meanwhile still gets its mark: the graph runs the same.
        app.mb.graph.nodes[0].x += 40.0;
        finish_model_run(&mut app);
        assert_eq!(app.session.map().layers.len(), layers + 2);
        assert!(app.mb.graph.nodes.iter().all(|n| app.mb.status.get(&n.id) == Some(&Status::Done)));
        assert!(
            app.mb.log.last().is_some_and(|(line, kind)| *kind == LogKind::Ok && line.starts_with("Run finished.")),
            "{:?}",
            app.mb.log
        );
        // Run pressed twice: the second waits for the first, and each marks the canvas as it lands.
        run_model(&mut app);
        run_model(&mut app);
        finish_model_run(&mut app);
        assert_eq!(app.session.map().layers.len(), layers + 4);
        assert!(app.mb.graph.nodes.iter().all(|n| app.mb.status.get(&n.id) == Some(&Status::Done)));
        assert!(app.mb.log.iter().any(|(line, _)| line.starts_with("Buffer made")), "{:?}", app.mb.log);
        assert!(app.mb.running.is_empty());
        // Cancelled: nothing added, and the canvas says so without the last run's marks.
        run_model(&mut app);
        app.reads.cancel_for_tests();
        finish_model_run(&mut app);
        assert_eq!(app.session.map().layers.len(), layers + 4);
        assert!(app.mb.status.is_empty());
        assert_eq!(app.mb.log, vec![("Run failed: Run Model of Model was cancelled".to_string(), LogKind::Error)]);
        app.reads_off_frame = false;

        app.mb.name = "Dissolved cities".into();
        assert!(app.mb.dirty());
        assert!(save(&mut app));
        assert!(!app.mb.dirty());
        let m = app.session.project.models.iter().find(|m| m.name == "Dissolved cities").unwrap();
        assert_eq!(m.graph.as_ref().unwrap(), &app.mb.graph);
        assert_eq!(m.steps.len(), 2);
    }

    /// Model Designer over the sample project, settled, with its palette on the left.
    fn palette_harness() -> egui_kittest::Harness<'static, RustGisApp> {
        let mut app = RustGisApp::with_sample();
        app.run("ui.modelDesigner", Value::Null).unwrap();
        let mut h = harness(app);
        h.run_steps(6);
        h
    }

    fn tools(h: &egui_kittest::Harness<'_, RustGisApp>) -> Vec<(String, f32, f32)> {
        h.state().mb.graph.nodes.iter().map(|n| (n.tool.clone().unwrap_or_default(), n.x, n.y)).collect()
    }

    /// The palette's first tool row: a row further down, such as Buffer's, leaves the window when a
    /// tool is added to a toolbox above it.
    fn first_tool() -> &'static ToolSpec {
        &rustgis_engine::analysis::TOOLS[0]
    }

    /// #3034: a swipe of a finger over the tool rows scrolls the palette; it drags no tool.
    #[test]
    fn a_swipe_over_the_palette_scrolls_and_adds_no_tool() {
        use egui_kittest::kittest::Queryable;
        let mut h = palette_harness();
        let row = h.get_by_label(first_tool().name).rect();
        let from = row.center();
        // Onto the canvas, so a row that took the swipe would drop its tool there.
        crate::panes::tests::touch_drag(&mut h, from, pos2(700.0, from.y - 3.0 * row.height()), 0);
        h.run_steps(3);
        assert!(tools(&h).is_empty(), "{:?}", tools(&h));
        assert!(h.get_by_label(first_tool().name).rect().center().y < from.y - 1.0, "the swipe did not scroll the palette");
    }

    /// #3034: a tap of a finger on a tool row still adds the tool.
    #[test]
    fn a_tap_on_a_palette_tool_adds_it() {
        use egui::{PointerButton, TouchDeviceId, TouchId, TouchPhase};
        use egui_kittest::kittest::Queryable;
        let mut h = palette_harness();
        let at = h.get_by_label(first_tool().name).rect().center();
        let touch = |phase| Event::Touch { device_id: TouchDeviceId(1), id: TouchId(1), phase, pos: at, force: None };
        let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        h.input_mut().events.extend([Event::PointerMoved(at), touch(TouchPhase::Start), button(true)]);
        h.step();
        h.input_mut().events.extend([touch(TouchPhase::End), button(false), Event::PointerGone]);
        h.step();
        h.run_steps(3);
        assert_eq!(tools(&h).iter().map(|t| t.0.as_str()).collect::<Vec<_>>(), [first_tool().id]);
    }

    /// #3034: a finger held on a tool row adds nothing until it moves; moved to the canvas and
    /// let go, it drops the tool where a mouse drag drops it.
    #[test]
    fn a_long_press_then_a_move_drops_a_tool_on_the_canvas() {
        use egui_kittest::kittest::Queryable;
        let to = pos2(700.0, 400.0);
        let mut mouse = palette_harness();
        let from = mouse.get_by_label(first_tool().name).rect().center();
        crate::panes::tests::drag_layer(&mut mouse, from, to);
        mouse.run_steps(3);
        assert_eq!(tools(&mouse).len(), 1, "the mouse drag drops the tool");

        let mut held = palette_harness();
        crate::panes::tests::touch_drag(&mut held, from, from, 6);
        held.run_steps(3);
        assert!(tools(&held).is_empty(), "a long press alone added {:?}", tools(&held));

        // Held and then moved up, the tool is carried: the list stays where it was.
        let mut up = palette_harness();
        crate::panes::tests::touch_drag(&mut up, from, from - vec2(0.0, 80.0), 6);
        up.run_steps(10);
        assert!((up.get_by_label(first_tool().name).rect().center().y - from.y).abs() < 0.5, "the palette scrolled");

        let mut secondary = palette_harness();
        let button =
            |pos, pressed| Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
        for event in [Event::PointerMoved(from), button(from, true), Event::PointerMoved(to), button(to, false)] {
            secondary.event(event);
            secondary.step();
        }
        secondary.run_steps(3);
        assert!(tools(&secondary).is_empty(), "the secondary button added {:?}", tools(&secondary));

        let mut h = palette_harness();
        crate::panes::tests::touch_drag(&mut h, from, to, 6);
        h.run_steps(3);
        assert_eq!(tools(&h), tools(&mouse));
    }

    /// #3034: `+ Input` and `+ Output`, above the list, are dragged onto the canvas at once by
    /// the mouse and by a finger, their name following the pointer meanwhile.
    #[test]
    fn the_input_and_output_buttons_drag_onto_the_canvas() {
        use egui_kittest::kittest::Queryable;
        let to = pos2(700.0, 400.0);
        // How many times `label` is drawn: the button, and the ghost while it is carried.
        let drawn = |h: &egui_kittest::Harness<'_, RustGisApp>, label: &str| {
            h.output().shapes.iter().filter(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label)).count()
        };
        for (label, kind) in [("+ Input", ModelNodeKind::Input), ("+ Output", ModelNodeKind::Output)] {
            let kinds = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().mb.graph.nodes.iter().map(|n| n.kind).collect::<Vec<_>>();
            let mut h = palette_harness();
            let from = h.get_by_label(label).rect().center();
            assert_eq!(drawn(&h, label), 1);
            let button =
                |pos, pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            for event in [Event::PointerMoved(from), button(from, true), Event::PointerMoved(to)] {
                h.event(event);
                h.step();
            }
            assert_eq!(drawn(&h, label), 2, "no ghost of {label} mid-drag");
            h.event(button(to, false));
            h.run_steps(3);
            assert_eq!(kinds(&h), [kind]);
            assert_eq!(drawn(&h, label), 1, "the ghost of {label} stayed");

            let mut finger = palette_harness();
            crate::panes::tests::touch_drag(&mut finger, from, to, 0);
            finger.run_steps(3);
            assert_eq!(kinds(&finger), [kind], "a finger on {label}");
        }
    }

    /// Delete removes the selected node with its wires, Ctrl+Z brings both back, Ctrl+D copies
    /// it; a map tab clicked (or a map activated) hides Model Designer, its tab shows it again.
    #[test]
    fn keys_edit_the_canvas_and_tabs_switch_views() {
        let mut app = RustGisApp::with_sample();
        app.run("ui.modelDesigner", Value::Null).unwrap();
        let a = app.mb.add(&Add::Input, pos2(0.0, 0.0));
        let b = app.mb.add(&Add::Tool("buffer"), pos2(220.0, 0.0));
        app.mb.connect(&a, &b, "input", false).unwrap();
        app.mb.selected = Some(b.clone());
        let mut h = harness(app);
        h.run_steps(3);
        let key = |key, modifiers| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
        let layers = h.state().session.map().layers.len();

        h.event(key(Key::Delete, Modifiers::NONE));
        h.step();
        assert_eq!(h.state().mb.graph.nodes.len(), 1);
        assert!(h.state().mb.graph.edges.is_empty());
        assert_eq!(h.state().session.map().layers.len(), layers, "Delete didn't reach the map's layers");

        h.event(key(Key::Z, Modifiers::COMMAND));
        h.step();
        assert_eq!(h.state().mb.graph.nodes.len(), 2);
        assert_eq!(h.state().mb.graph.edges.len(), 1);

        h.state_mut().mb.selected = Some(b.clone());
        h.event(key(Key::D, Modifiers::COMMAND));
        h.step();
        assert_eq!(h.state().mb.graph.nodes.len(), 3);
        assert_ne!(h.state().mb.selected.as_deref(), Some(b.as_str()), "the copy is selected");

        h.state_mut().run("map.new", Value::Null).unwrap();
        h.run_steps(2);
        assert!(!h.state().mb.shown(), "another map came into view");
        assert!(h.state().mb.open, "the tab stays");
        h.state_mut().run("ui.modelDesigner", Value::Null).unwrap();
        h.run_steps(2);
        assert!(h.state().mb.shown());
        assert_eq!(h.state().mb.graph.nodes.len(), 3, "the canvas is kept");
    }

    /// A layer clicked in the list with a node selected on the canvas: Delete is the list's. It
    /// removes that layer and leaves the node (#2945).
    #[test]
    fn delete_is_the_layer_lists_while_it_is_in_use() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.ui.right_open.clear();
        app.ui.right = None;
        app.run("ui.modelDesigner", Value::Null).unwrap();
        let node = app.mb.add(&Add::Input, pos2(0.0, 0.0));
        app.mb.selected = Some(node);
        let layers = app.session.map().layers.len();
        // The whole window: the layer list beside the canvas.
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1300.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(6);
        assert!(h.state().mb.shown());
        h.get_by_label("Rivers").click();
        h.run_steps(2);
        h.event(Event::Key { key: Key::Delete, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
        h.run_steps(2);
        assert_eq!(h.state().mb.graph.nodes.len(), 1, "the node stays");
        assert_eq!(h.state().session.map().layers.len(), layers - 1);
        assert!(h.state().session.map().layer_by_name("Rivers").is_none(), "Delete removed the layer clicked in the list");
        // The key still held, and the wheel turned over the canvas: its repeats stay the layer
        // list's, and the node stays.
        let canvas = pos2(800.0, 500.0);
        h.event(Event::PointerMoved(canvas));
        h.step();
        h.event(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0.0, 1.0),
            modifiers: Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        });
        h.run_steps(2);
        h.event(Event::Key { key: Key::Delete, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
        h.run_steps(2);
        assert_eq!(h.state().mb.graph.nodes.len(), 1, "a held Delete's repeat on the canvas leaves the node");
        assert_eq!(h.state().session.map().layers.len(), layers - 1);
    }

    /// The old id, `ui.modelBuilder`, opens and closes Model Designer, and settings that hold it
    /// become the new id: a shortcut its button shows, the one Quick Access pin, and Show Me.
    #[test]
    fn the_old_command_id_still_works() {
        let mut app = RustGisApp::with_sample();
        app.run("ui.modelBuilder", Value::Null).unwrap();
        assert!(app.mb.shown());
        app.run("ui.modelBuilder", json!({"close": true})).unwrap();
        assert!(!app.mb.open);

        assert!(app.ui.keymap.apply_preferences(r#"[{"keys":"Mod+Alt+M","command":"ui.modelBuilder"}]"#));
        assert_eq!(app.ui.keymap.keys_for("ui.modelDesigner", &Value::Null).count(), 1);
        assert_eq!(crate::keymap::label(&app, "ui.modelDesigner", &Value::Null), "Model Designer");

        app.run("ui.quickAccess", json!({"command": "ui.modelBuilder"})).unwrap();
        assert_eq!(app.ui.quick_access, ["ui.modelDesigner"]);
        app.run("ui.quickAccess", json!({"command": "ui.modelDesigner"})).unwrap();
        assert!(app.ui.quick_access.is_empty(), "one pin, whichever id is used");

        let file = r#"{"rustgis_shortcuts":1,"bindings":[{"keys":"Mod+Alt+J","command":"ui.modelBuilder"}]}"#;
        let seen = app.run("ui.shortcuts.import", json!({"text": file})).unwrap();
        assert_eq!(seen["unknown_commands"], 0, "{seen}");

        // The Tasks pane starts Show Me itself, not through `ui.taskShowMe`.
        let step = json!({"title": "", "command": "ui.modelBuilder", "params": null});
        crate::showme::start(&mut app, &serde_json::from_value(step).unwrap());
        let shown = app.ui.show_me.as_ref().unwrap();
        assert_eq!((shown.id.as_str(), shown.label.as_str()), ("ui.modelDesigner", "Model Designer"));

        // Saved pins replace those there, the old id and the new as one.
        let saved = |pins: &'static str| crate::Services {
            load_pref: Some(Box::new(move |key| (key == "quick_access").then(|| pins.to_string()))),
            ..Default::default()
        };
        app = app.with_services(saved("ui.modelBuilder,ui.modelDesigner,map.zoomFull"));
        assert_eq!(app.ui.quick_access, ["ui.modelDesigner", "map.zoomFull"]);
        app = app.with_services(saved(""));
        assert!(app.ui.quick_access.is_empty());
    }

    /// Closing with unsaved changes asks first; Discard closes, Cancel keeps the model open.
    #[test]
    fn closing_asks_about_unsaved_changes() {
        let mut app = RustGisApp::with_sample();
        app.run("ui.modelDesigner", Value::Null).unwrap();
        app.mb.add(&Add::Tool("buffer"), pos2(0.0, 0.0));
        app.run("ui.modelDesigner", json!({"close": true})).unwrap();
        assert!(app.mb.open && app.mb.confirm.is_some());
        app.mb.confirm = None;
        proceed(&mut app, Pending::Close);
        assert!(!app.mb.open && !app.mb.shown());
    }

    #[test]
    fn moving_the_layout_keeps_model_designer_visible() {
        let mut app = RustGisApp::with_sample();
        app.run("layout.new", json!({"name": "First"})).unwrap();
        app.run("layout.new", json!({"name": "Second"})).unwrap();
        app.run("ui.modelDesigner", Value::Null).unwrap();
        assert!(app.mb.shown());
        app.run("layout.move", json!({"name": "Second", "to": 0})).unwrap();
        follow_view(&mut app);
        assert!(app.mb.shown());
    }

    /// Opening another project closes Model Designer and drops its canvas.
    #[test]
    fn another_project_drops_the_canvas() {
        let mut app = RustGisApp::with_sample();
        app.run("ui.modelDesigner", Value::Null).unwrap();
        app.mb.add(&Add::Tool("buffer"), pos2(0.0, 0.0));
        app.mb.saved_as = Some("Old".into());
        // A run under way when the project changes still lands after the reset.
        app.mb.running.push_back((app.session.project_starts, app.mb.graph.clone()));
        app.run("project.new", Value::Null).unwrap();
        follow_view(&mut app);
        assert!(!app.mb.open && app.mb.graph.nodes.is_empty() && app.mb.saved_as.is_none());
        // Its landing takes its own place, not that of a run asked in this project, and leaves
        // this canvas as it is.
        app.mb.running.push_back((app.session.project_starts, app.mb.graph.clone()));
        app.mb.log("Running…", LogKind::Info);
        landed(&mut app, crate::Landed::NotRun("another project was opened".into()));
        assert_eq!(app.mb.log, vec![("Running…".to_string(), LogKind::Info)]);
        assert_eq!(app.mb.running.len(), 1);
        // Another model's run landing first, in this project, leaves it too.
        let mut other = app.mb.graph.clone();
        other.nodes.push(Default::default());
        app.mb.running.push_front((app.session.project_starts, other.clone()));
        landed(&mut app, crate::Landed::NotRun("cancelled".into()));
        assert_eq!(app.mb.log, vec![("Running…".to_string(), LogKind::Info)]);
        assert_eq!(app.mb.running.len(), 1);
        // The canvas's own run lands; another graph's landing after it leaves its ending shown.
        app.mb.waiting = true;
        landed(&mut app, crate::Landed::NotRun("cancelled".into()));
        let shown = app.mb.log.clone();
        assert_eq!(shown, vec![("Run failed: cancelled".to_string(), LogKind::Error)]);
        app.mb.running.push_back((app.session.project_starts, other));
        landed(&mut app, crate::Landed::NotRun("cancelled".into()));
        assert_eq!(app.mb.log, shown);
    }

    #[test]
    fn copy_as_script_copies_lines_and_refuses_a_model_from_a_file() {
        let mut app = RustGisApp::with_sample();
        app.run("model.new", json!({"name": "M", "steps": [{"tool": "buffer", "params": {"input": "Cities", "distance": 5}}]})).unwrap();
        app.run("ui.modelDesigner", json!({"name": "M"})).unwrap();
        let ctx = egui::Context::default();
        let copied = |app: &mut RustGisApp| {
            let mut out = ctx.run_ui(Default::default(), |ui| copy_as_script(app, ui.ctx()));
            out.textures_delta.clear();
            out.platform_output.commands.into_iter().find_map(|c| match c {
                egui::OutputCommand::CopyText(t) => Some(t),
                _ => None,
            })
        };
        assert!(copied(&mut app).unwrap().starts_with("gp.run "));
        // A canvas of the user's own that shares a file's model's name is still theirs.
        app.run("model.new", json!({"name": "Theirs", "graph": app.mb.graph, "imported": true})).unwrap();
        app.mb.name = "Theirs".into();
        assert!(copied(&mut app).is_some(), "{:?}", app.mb.log);
        app.mb.imported = true;
        assert_eq!(copied(&mut app), None);
        assert!(matches!(app.mb.log.last(), Some((_, LogKind::Error))));
    }

    /// Old models (steps with `%n`) open on the canvas as graphs.
    #[test]
    fn step_models_open_as_graphs() {
        let mut app = RustGisApp::with_sample();
        app.run(
            "model.new",
            json!({"name": "Old", "steps": [{"tool": "buffer", "params": {"input": "Cities", "distance": 5}}, {"tool": "dissolve", "params": {"input": "%1"}}]}),
        )
        .unwrap();
        app.session.project.models.last_mut().unwrap().graph = None;
        app.run("ui.modelDesigner", json!({"name": "Old"})).unwrap();
        assert_eq!(app.mb.graph.nodes.len(), 3);
        assert_eq!(app.mb.graph.edges.len(), 2);
        assert!(!app.mb.imported);
    }

    #[test]
    fn saving_after_undo_restores_steps_compares_their_inputs() {
        let mut app = RustGisApp::with_sample();
        app.run("model.new", json!({"name": "Old", "steps": [{"tool": "buffer", "params": {"input": "Cities", "distance": 5}}]})).unwrap();
        open(&mut app, Some("Old")).unwrap();
        assert!(save(&mut app));
        load_saved(&mut app, "Old").unwrap();
        app.session.run("edit.undo", &Value::Null).unwrap();
        assert!(app.session.project.models.last().unwrap().graph.is_none());

        let i = app.mb.graph.nodes.iter().position(|n| n.kind == ModelNodeKind::Input).unwrap();
        pick_input(&mut app, i, "Countries".into());
        assert!(!save(&mut app));
        assert!(app.session.project.models.last().unwrap().graph.is_none());
        app.mb.undo();
        app.mb.graph.nodes[i].x += 24.0;
        assert!(save(&mut app));
        assert_eq!(app.session.project.models.last().unwrap().graph.as_ref(), Some(&app.mb.graph));
    }

    /// A step model beyond the conversion limit keeps its steps and the current canvas on
    /// every open route, including import and an accepted discard prompt.
    #[test]
    fn oversized_step_models_do_not_replace_the_canvas() {
        let mut app = RustGisApp::with_sample();
        app.run("model.new", json!({"name": "Keep", "steps": [{"tool": "buffer", "params": {"input": "Cities"}}]})).unwrap();
        app.run("ui.modelDesigner", json!({"name": "Keep"})).unwrap();
        let graph = app.mb.graph.clone();
        let steps = vec![json!({"tool": "buffer", "params": {}}); 1001];
        app.run("model.new", json!({"name": "Large", "steps": steps})).unwrap();
        let models = app.session.project.models.clone();

        let error = app.run("ui.modelDesigner", json!({"name": "Large"})).unwrap_err();
        assert!(error.contains("1001 steps") && error.contains("at most 1000"), "{error}");
        for route in 0..2 {
            app.session.notices.clear();
            if route == 0 {
                imported(&mut app, &json!({"model": "Large"}));
            } else {
                proceed(&mut app, Pending::Open("Large".into()));
            }
            assert!(app.session.notices.iter().any(|notice| notice.error && notice.text.contains("1001 steps")));
            assert_eq!(app.mb.graph, graph);
            assert_eq!(app.mb.saved_as.as_deref(), Some("Keep"));
            assert_eq!(app.session.project.models, models);
        }
        // With unsaved changes, it is refused before the user is asked to discard them.
        app.mb.name = "Keep edited".into();
        assert!(app.mb.dirty());
        let error = app.run("ui.modelDesigner", json!({"name": "Large"})).unwrap_err();
        assert!(error.contains("1001 steps"), "{error}");
        assert!(app.mb.confirm.is_none(), "no discard prompt for a model that can't be opened");
    }
}
