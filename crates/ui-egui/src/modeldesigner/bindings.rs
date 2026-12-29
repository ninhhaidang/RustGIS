//! Input identity across project revisions and canvas edits. Project Undo can
//! change the saved graph independently of canvas Undo. Only the latter
//! restores per-node selections, including choices made before a layer vanished.
use super::{CanvasEdit, ModelGraph, ModelNode, ModelNodeKind, model, saved_graph};
use rustgis_engine::Session;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq)]
enum RenamedInput {
    Automatic(u64),
    NeedsSelection,
    Selected(u64, u64),
}

#[derive(Clone, Default)]
pub(super) struct NodeBindings {
    /// Input node IDs whose layer disappeared without a confirmed rename.
    layers: HashSet<String>,
    /// Input node IDs that named a standalone table when it disappeared.
    tables: HashSet<String>,
    /// Automatically renamed inputs still need a choice if several maps offer the name.
    /// A reselected name confirms only this live map and layer.
    renamed: HashMap<String, RenamedInput>,
}

impl NodeBindings {
    pub(super) fn duplicate(&mut self, source: &str, target: &str) {
        for missing in [&mut self.layers, &mut self.tables] {
            if missing.contains(source) {
                missing.insert(target.to_owned());
            }
        }
        if let Some(binding) = self.renamed.get(source).copied() {
            self.renamed.insert(target.to_owned(), binding);
        }
    }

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

    pub(super) fn forget(&mut self, id: &str) {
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

type InputChoices = Vec<(String, Option<String>)>;

// Only current choices can confirm a rename. When the user changes inputs,
// freeze the spellings reachable at that Save. Never learn new spellings for
// an earlier choice from a later, independent branch of project history.
enum InputRevision {
    Current,
    // Layer renames never rewrite steps. The revision identifies the original
    // steps even when a file-like layer name would convert differently today.
    OpenedSteps,
    Earlier(Vec<InputChoices>),
}

impl InputRevision {
    fn accepts(&self, graph: &ModelGraph) -> bool {
        match self {
            Self::Current | Self::OpenedSteps => true,
            Self::Earlier(choices) => {
                choices.iter().any(|inputs| input_choices(graph).eq(inputs.iter().map(|(id, name)| (id.as_str(), name.as_deref()))))
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Bindings {
    /// Revisions opened or saved here can be restored by project
    /// Undo. Only those with unchanged inputs can confirm a layer rename.
    saved_revisions: HashMap<u64, InputRevision>,
    /// Live names by layer identity at the previous refresh.
    layer_names: HashMap<u64, String>,
    /// Missing inputs still referenced by the canvas or its history. None means
    /// several identities disappeared, so a survivor cannot establish a binding.
    missing_inputs: HashMap<String, Option<u64>>,
    pub(super) nodes: NodeBindings,
    table_names: HashSet<String>,
    table_ids: HashSet<u32>,
    /// Layer instance to map instance at the last refresh, when tables could be shadowed.
    layer_maps: HashMap<u64, u64>,
    active_map: Option<u64>,
    layer_revision: Option<u64>,
}

impl Bindings {
    pub(super) fn opened(&mut self, revision: u64, model: &rustgis_engine::project::Model) {
        let inputs = if model.graph.is_some() { InputRevision::Current } else { InputRevision::OpenedSteps };
        self.saved_revisions.insert(revision, inputs);
    }

    pub(super) fn saved(&mut self, session: &Session, saved: &str, previous: Option<&str>, baseline: &ModelGraph, graph: &ModelGraph) {
        let revisions = &mut self.saved_revisions;
        if previous.is_none_or(|old| !old.eq_ignore_ascii_case(saved)) {
            revisions.clear();
        } else if input_choices(baseline).eq(input_choices(graph)) {
            *revisions = session.model_history_revisions(saved).filter_map(|id| revisions.remove(&id).map(|kind| (id, kind))).collect();
        } else if !revisions.is_empty() {
            // Several renames can pass between frames. A model revision alone
            // cannot tell which spelling Undo will restore.
            let mut retained = HashMap::new();
            for (id, historical) in session.model_history(saved) {
                match revisions.get(&id) {
                    Some(InputRevision::Current) => {
                        let Some(prior) = historical else { continue };
                        let entry = retained.entry(id).or_insert_with(|| InputRevision::Earlier(Vec::new()));
                        if !entry.accepts(prior)
                            && let InputRevision::Earlier(choices) = entry
                        {
                            choices.push(snapshot(prior));
                        }
                    }
                    Some(_) => {
                        if let Some(existing) = revisions.remove(&id) {
                            retained.insert(id, existing);
                        }
                    }
                    None => {}
                }
            }
            *revisions = retained;
        }
        revisions.insert(session.project.model_revision(saved), InputRevision::Current);
    }

    pub(super) fn check_save(&self, session: &Session, saved: Option<&str>, canvas: &ModelGraph) -> Result<(), String> {
        let Some(saved) = saved else { return Ok(()) };
        let revision = self.saved_revisions.get(&session.project.model_revision(saved));
        if matches!(revision, Some(InputRevision::Current | InputRevision::OpenedSteps)) {
            return Ok(());
        }
        let Some(model) = session.project.models.iter().find(|m| m.name.eq_ignore_ascii_case(saved)) else { return Ok(()) };
        let graph = saved_graph(session, model)?;
        if revision.is_some_and(|r| r.accepts(&graph)) || input_choices(&graph).eq(input_choices(canvas)) {
            return Ok(());
        }
        Err(crate::i18n::fmt(
            "Saved inputs changed outside this canvas. Close and reopen '{name}' to review them before saving.",
            &[("name", saved)],
        ))
    }
}

pub(super) struct Canvas<'a> {
    pub graph: &'a mut ModelGraph,
    pub saved: &'a mut ModelGraph,
    pub saved_as: Option<&'a str>,
    pub undo: &'a mut [CanvasEdit],
    pub redo: &'a mut [CanvasEdit],
}

/// Layer changes observed between two snapshots, shared by the canvas and its history.
struct LayerChanges<'a> {
    affected_names: HashSet<String>,
    changes: HashMap<String, &'a String>,
    vanished: HashSet<String>,
    missing: &'a HashMap<String, Option<u64>>,
    moved: HashMap<String, u64>,
}

#[derive(Default)]
pub(super) struct Refresh {
    pub changed: bool,
    pub warning: Option<String>,
}

impl Bindings {
    /// A model edit can change an input without renaming any layer. Follow live
    /// layer identities across project revisions, independently of canvas saves.
    pub(super) fn refresh(&mut self, session: &Session, mut mb: Canvas<'_>) -> Refresh {
        let mut result = Refresh::default();
        if self.layer_revision == Some(session.revision) {
            return result;
        }
        self.layer_revision = Some(session.revision);
        let project = &session.project;
        let live = project.maps.iter().flat_map(|m| &m.layers).map(|l| (l.instance_id(), l.name.clone())).collect();
        // A hidden Designer can miss a map switch followed by a removal. Keep
        // the owner of each layer so we can check both maps after it is gone.
        let active = session.map().instance_id();
        let prior_active = self.active_map.replace(active);
        let prior_maps = std::mem::take(&mut self.layer_maps);
        if !project.tables.is_empty() {
            for map in &project.maps {
                self.layer_maps.extend(map.layers.iter().map(|l| (l.instance_id(), map.instance_id())));
            }
        }
        // A table may disappear between the rename and the next Designer frame.
        let tables = project.tables.iter().map(|t| t.name.to_ascii_lowercase()).collect();
        let prior_ids = std::mem::replace(&mut self.table_ids, project.tables.iter().map(|t| t.id).collect());
        let prior_tables = std::mem::replace(&mut self.table_names, tables);
        // A table-only revision can leave a layer with the same name. Remember
        // the affected choices before discarding the old table lookup.
        if !prior_tables.is_subset(&self.table_names) || !prior_ids.is_subset(&self.table_ids) {
            let removed = |name: &str| {
                let name = name.trim();
                let key = name.to_ascii_lowercase();
                (prior_tables.contains(&key) && !self.table_names.contains(&key))
                    || name.parse::<u32>().is_ok_and(|id| prior_ids.contains(&id) && !self.table_ids.contains(&id))
            };
            self.nodes.remember_tables(mb.graph, removed);
            for edit in mb.undo.iter_mut().chain(mb.redo.iter_mut()) {
                edit.bindings.remember_tables(&edit.graph, removed);
            }
        }
        if self.layer_names == live {
            return result;
        }
        let mut previous = std::mem::replace(&mut self.layer_names, live);
        // Count returning identities before adding them to the rename baseline.
        // Even a return under the same name clears the missing marker on Undo.
        let restored = self
            .layer_names
            .iter()
            .filter(|(id, _)| !previous.contains_key(id))
            .map(|(_, name)| name.to_ascii_lowercase())
            .collect::<HashSet<_>>();
        let mut missing = std::mem::take(&mut self.missing_inputs);
        // A project Undo can bring a known identity back under an earlier name.
        missing.retain(|name, id| {
            if let Some(id) = *id
                && self.layer_names.contains_key(&id)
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
        let counts = name_counts(&self.layer_names);
        let mut candidates = HashMap::new();
        let mut moved = HashMap::new();
        // An outside Save can look exactly like a rename in two snapshots.
        // Only follow the engine's edits to the graph this canvas opened or saved.
        let current = mb
            .saved_as
            .filter(|name| matches!(self.saved_revisions.get(&project.model_revision(name)), Some(InputRevision::Current)))
            .and_then(|name| project.models.iter().find(|m| m.name.eq_ignore_ascii_case(name)))
            .and_then(|m| m.graph.as_ref());
        let was_table = |name: &str| prior_tables.contains(name) || name.trim().parse::<u32>().is_ok_and(|id| prior_ids.contains(&id));
        let mut vanished = HashSet::new();
        let mut ambiguous = HashSet::new();
        for (&id, old) in &previous {
            match self.layer_names.get(&id) {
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
                    // Only a loss outside both the last displayed map and the
                    // map used for Run is unrelated to a namesake table input.
                    if let Some(&owner) = prior_maps.get(&id)
                        && Some(owner) != prior_active
                        && owner != active
                        && was_table(&old.to_ascii_lowercase())
                    {
                        continue;
                    }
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
            let observed = LayerChanges { affected_names, changes, vanished, missing: &missing, moved };
            let (changed, retained) = self.apply_input_renames(&mut mb, current, observed);
            result.changed = changed;
            ambiguous.extend(retained);
            if !ambiguous.is_empty() {
                // Count a name once across the canvas and its history.
                let mut affected = [&*mb.graph]
                    .into_iter()
                    .chain(mb.undo.iter().chain(mb.redo.iter()).map(|edit| &edit.graph))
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
                    result.warning = Some(warning);
                }
            }
        }

        // Bound missing bindings by the names still in the editor, even across saves.
        if !missing.is_empty() {
            for graph in [&*mb.saved, &*mb.graph].into_iter().chain(mb.undo.iter().chain(mb.redo.iter()).map(|edit| &edit.graph)) {
                for node in &graph.nodes {
                    if node.kind == ModelNodeKind::Input
                        && let Some(layer) = &node.layer
                        && let Some((name, id)) = missing.remove_entry(&layer.trim().to_ascii_lowercase())
                    {
                        self.missing_inputs.insert(name, id);
                    }
                }
            }
        }
        result
    }

    /// The saved graph can settle an ambiguous rename only for its own input.
    /// A rename preserves node order and ids. Ignore pairs that no longer line up.
    fn apply_input_renames(
        &mut self,
        mb: &mut Canvas<'_>,
        current: Option<&ModelGraph>,
        observed: LayerChanges<'_>,
    ) -> (bool, HashSet<String>) {
        let LayerChanges { affected_names, changes, vanished, missing, moved } = observed;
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
        let mut rewrite = |graph: &mut ModelGraph, lost: &mut NodeBindings, history: bool| {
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
                        moved.get(&key).copied().filter(|id| self.layer_names.get(id).is_some_and(|name| name.eq_ignore_ascii_case(new)));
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
        let changed = rewrite(mb.graph, &mut self.nodes, false);
        for edit in mb.undo.iter_mut().chain(mb.redo.iter_mut()) {
            rewrite(&mut edit.graph, &mut edit.bindings, true);
        }
        (changed, retained_tables)
    }
}

fn snapshot(graph: &ModelGraph) -> InputChoices {
    input_choices(graph).map(|(id, name)| (id.to_owned(), name.map(str::to_owned))).collect()
}

pub(super) fn input_choices(graph: &ModelGraph) -> impl Iterator<Item = (&str, Option<&str>)> {
    graph.nodes.iter().filter(|n| n.kind == ModelNodeKind::Input).map(|n| (n.id.as_str(), n.layer.as_deref()))
}

fn shared_layer_name(project: &rustgis_engine::project::Project, name: &str) -> bool {
    project.maps.len() > 1 && project.maps.iter().filter(|m| m.layer_by_name(name).is_some()).nth(1).is_some()
}

/// A renamed input must still identify exactly one layer on the active map
/// when Run is requested, when queued work starts and when results land.
pub(crate) fn selected_layer(session: &Session, name: &str) -> Option<(u64, u64)> {
    let map = session.map();
    let mut matches = map.layers.iter().filter(|l| l.name.eq_ignore_ascii_case(name));
    let layer = matches.next()?;
    matches.next().is_none().then(|| (map.instance_id(), layer.instance_id()))
}

/// The name of the standalone table `name` gives when no layer of the active map has either name
/// and picking that name reaches the same table: Run looks for a layer on that map alone, so
/// picking it from the list can only mean that table.
fn only_table<'a>(session: &'a Session, name: &str) -> Option<&'a str> {
    let tables = &session.project.tables;
    let idx = rustgis_engine::project::find_table(tables, name)?;
    let table = tables.get(idx)?;
    let layer = |name: &str| session.map().layer_by_name(name).is_some();
    (!layer(name) && !layer(&table.name) && rustgis_engine::project::find_table(tables, &table.name) == Some(idx))
        .then_some(table.name.as_str())
}

/// The picker stores just a name, so clicking a namesake cannot distinguish
/// the table from a layer, or two layers on the active map.
fn input_recovery(session: &Session, name: &str, renamed: bool) -> String {
    let args = &[("name", name)];
    if let Some(table) = only_table(session, name) {
        // The picker lists the table by its name, though the input may give its id.
        crate::i18n::fmt(
            "No layer on the active map is named '{name}', but a standalone table is. Select '{table}' again to use the table.",
            &[("name", name), ("table", table)],
        )
    } else if rustgis_engine::project::find_table(&session.project.tables, name).is_some() {
        crate::i18n::fmt(
            "A standalone table also uses '{name}'. Choose a different input or give the layer a unique name and select it again.",
            args,
        )
    } else if renamed && selected_layer(session, name).is_some() && shared_layer_name(&session.project, name) {
        crate::i18n::fmt("Several maps have a layer named '{name}'. Select the input layer again on the intended map before running.", args)
    } else if renamed && selected_layer(session, name).is_some() {
        crate::i18n::fmt("The selected layer changed. Select '{name}' again on the intended map before running.", args)
    } else {
        crate::i18n::fmt(
            "Cannot identify a unique layer named '{name}'. Choose a different input or give the intended layer a unique name.",
            args,
        )
    }
}

impl Bindings {
    pub(super) fn check_run(&self, graph: &ModelGraph, session: &Session, mut record: impl FnMut(&str, u64)) -> Result<(), String> {
        // The saved name can be correct even when another map has since taken it.
        for node in &graph.nodes {
            let binding = match self.nodes.renamed.get(&node.id) {
                Some(binding) => binding,
                None if self.nodes.layers.contains(&node.id) => &RenamedInput::NeedsSelection,
                None => continue,
            };
            let Some(name) = node.layer.as_deref().map(str::trim) else { continue };
            let selected = selected_layer(session, name);
            let changed = match binding {
                RenamedInput::Selected(map, layer) => selected != Some((*map, *layer)),
                RenamedInput::NeedsSelection => true,
                RenamedInput::Automatic(id) => {
                    selected.map(|(_, layer)| layer) != Some(*id)
                        || self.nodes.layers.contains(&node.id)
                        || shared_layer_name(&session.project, name)
                }
            };
            if changed {
                return Err(input_recovery(session, name, true));
            }
            if let Some((_, layer)) = selected {
                record(name, layer);
            }
        }
        Ok(())
    }

    pub(super) fn pick(&self, session: &Session, node: &ModelNode, name: String) -> Result<Option<Pick>, String> {
        let missing = &self.nodes;
        let confirm = (missing.renamed.contains_key(&node.id) || missing.layers.contains(&node.id))
            && node.layer.as_deref().is_some_and(|old| old.trim().eq_ignore_ascii_case(&name));
        let mut confirmation = None;
        if session.map().layers.iter().filter(|l| l.name.eq_ignore_ascii_case(&name)).nth(1).is_some()
            || (rustgis_engine::project::find_table(&session.project.tables, &name).is_some()
                && session.map().layer_by_name(&name).is_some())
        {
            return Err(input_recovery(session, &name, confirm));
        }
        // Picking the table settles an input whose layer or table is gone, whichever it named before.
        if (confirm || missing.tables.contains(&node.id)) && only_table(session, &name).is_some() {
            return Ok(Some(Pick { name, confirmation }));
        }
        if confirm || node.layer.as_ref() == Some(&name) {
            // Reselecting a unique layer can settle a previously missing binding.
            if !(confirm || missing.tables.contains(&node.id)) {
                return Ok(None);
            }
            let unique = if confirm {
                confirmation = selected_layer(session, &name);
                confirmation.is_some()
            } else {
                session.project.maps.iter().flat_map(|m| &m.layers).filter(|l| l.name.eq_ignore_ascii_case(&name)).count() == 1
            };
            if !unique || rustgis_engine::project::find_table(&session.project.tables, &name).is_some() {
                return Err(input_recovery(session, &name, confirm));
            }
        }
        Ok(Some(Pick { name, confirmation }))
    }
}

pub(super) struct Pick {
    name: String,
    confirmation: Option<(u64, u64)>,
}

impl Pick {
    pub(super) fn apply(self, bindings: &mut NodeBindings, node: &mut ModelNode) {
        bindings.forget(&node.id);
        if let Some((map, layer)) = self.confirmation {
            bindings.renamed.insert(node.id.clone(), RenamedInput::Selected(map, layer));
        }
        node.layer = Some(self.name);
    }
}
