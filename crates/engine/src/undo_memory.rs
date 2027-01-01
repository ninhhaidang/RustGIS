//! Budget for Undo/Redo snapshots and data retained by them, the live project and queued readers.
use crate::{
    Project, Step,
    checkpoints::{Checkpoint, MAX_CHECKPOINTS},
    notice_text::NoticeText,
};
use rustgis_data::{Features, Piece};
use std::{
    collections::{HashMap, HashSet},
    mem::size_of,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

/// A shared piece of a layer's rows (a part of a column, of the ids or of the geometry), without
/// keeping it: snapshots that share a piece are charged for it once (#2431).
type Key = Piece;

// Every snapshot occupies a slot in a history stack, even if all its data is shared.
const STEP_BYTES: usize = size_of::<Step>();

/// Bound retained metadata copies and history traversal, alongside the estimated memory budget.
const MAX_HISTORY_STEPS: usize = 200;

fn step_bytes(step: &Step) -> usize {
    STEP_BYTES.saturating_add(key_buffer_bytes(&step.8.rows)).saturating_add(step.8.owned_bytes)
}

fn key_buffer_bytes(keys: &Allocations) -> usize {
    block(keys.capacity().saturating_mul(size_of::<Key>()))
}

/// The pieces of rows in a snapshot. The project keeps them alive.
pub(crate) type Allocations = Vec<Key>;

/// Row identities and the cost of large owned buffers in a snapshot. Cache the latter so
/// trimming and publishing do not revisit the contents of saved commands and models.
#[cfg_attr(test, derive(Clone))]
pub(crate) struct SnapshotMemory {
    rows: Allocations,
    owned_bytes: usize,
}

impl SnapshotMemory {
    pub(crate) fn of(project: &Project) -> Self {
        Self { rows: allocations(project), owned_bytes: owned_buffer_bytes(project) }
    }

    #[cfg(test)]
    pub(crate) fn same(&self, other: &Self) -> bool {
        self.owned_bytes == other.owned_bytes
            && self.rows.len() == other.rows.len()
            && self.rows.iter().zip(&other.rows).all(|(a, b)| a.id() == b.id() && a.is_held() == b.is_held())
    }
}

/// Charge separately allocated payloads copied with the project. Marker images are interned,
/// raster bytes and Jupyter attachments are shared, and layouts store font family names.
fn owned_buffer_bytes(project: &Project) -> usize {
    shallow_buffer_bytes(project).saturating_add(owned_parameter_bytes(project))
}

fn vec_bytes<T>(values: &Vec<T>) -> usize {
    block(values.capacity().saturating_mul(size_of::<T>()))
}

// Tree maps expose entry counts, so the entry buffer is an estimate of their node storage.
fn tree_bytes<K, V>(values: &std::collections::BTreeMap<K, V>) -> usize {
    block(values.len().saturating_mul(size_of::<(K, V)>()))
}

fn set_bytes<K>(values: &std::collections::BTreeSet<K>) -> usize {
    block(values.len().saturating_mul(size_of::<K>()))
}

fn custom_ramp_buffers(ramp: &rustgis_map::color::CustomRamp) -> usize {
    // The public views expose lengths, which are what a cloned name and stop list allocate.
    block(ramp.name().len()).saturating_add(block(std::mem::size_of_val(ramp.stops())))
}

fn labeling_buffers(labels: &rustgis_map::Labeling) -> usize {
    let mut bytes = vec_bytes(&labels.classes);
    let mut add = |cost| bytes = bytes.saturating_add(cost);
    for class in std::iter::once(&labels.default).chain(&labels.classes) {
        for text in [
            Some(&class.name),
            Some(&class.field),
            class.where_.as_ref(),
            class.font.as_ref(),
            class.wrap_char.as_ref(),
            class.by.text.as_ref(),
            class.by.size.as_ref(),
            class.by.color.as_ref(),
            class.by.angle.as_ref(),
            class.priority.as_ref(),
            class.square_to.as_ref().map(|square| &square.layer),
            class.guide.as_ref().map(|guide| &guide.layer),
            class.guide.as_ref().and_then(|guide| guide.field.as_ref()),
        ]
        .into_iter()
        .flatten()
        {
            add(block(text.capacity()));
        }
        for name in class.callout_from.iter().flatten() {
            add(block(name.capacity()));
        }
        add(tree_bytes(&class.abbreviations));
        for (word, abbreviation) in &class.abbreviations {
            add(block(word.capacity()));
            add(block(abbreviation.capacity()));
        }
        add(vec_bytes(&class.moved));
    }
    bytes
}

fn renderer_buffers(renderer: &rustgis_map::Renderer) -> usize {
    use rustgis_map::Renderer;

    fn class_buffers<K, V>(classes: &std::collections::BTreeMap<K, Vec<V>>) -> usize {
        classes.values().fold(tree_bytes(classes), |bytes, class| bytes.saturating_add(vec_bytes(class)))
    }

    let mut bytes = match renderer {
        Renderer::Unique { classes, class_labels, class_strokes, other_strokes, class_fills, other_fills, off, .. } => vec_bytes(classes)
            .saturating_add(set_bytes(off))
            .saturating_add(tree_bytes(class_labels))
            .saturating_add(class_buffers(class_strokes))
            .saturating_add(vec_bytes(other_strokes))
            .saturating_add(class_buffers(class_fills))
            .saturating_add(vec_bytes(other_fills)),
        Renderer::Graduated { breaks, symbols, class_labels, class_strokes, class_fills, off, .. } => vec_bytes(breaks)
            .saturating_add(set_bytes(off))
            .saturating_add(vec_bytes(symbols))
            .saturating_add(tree_bytes(class_labels))
            .saturating_add(class_buffers(class_strokes))
            .saturating_add(class_buffers(class_fills)),
        _ => 0,
    };
    let mut add = |cost| bytes = bytes.saturating_add(cost);
    let (field, ramp) = match renderer {
        Renderer::Unique { field, ramp, .. } | Renderer::Graduated { field, ramp, .. } => (Some(field), Some(ramp)),
        Renderer::Proportional { field, .. } => (Some(field), None),
        Renderer::Single(_) => (None, None),
    };
    if let Some(field) = field {
        add(block(field.capacity()));
    }
    if let Some(rustgis_map::color::Ramp::Custom(ramp)) = ramp {
        add(block(size_of::<rustgis_map::color::CustomRamp>()));
        add(custom_ramp_buffers(ramp));
    }
    match renderer {
        Renderer::Unique { classes, class_labels, class_strokes, class_fills, other_label, expression, off, heading, .. } => {
            for text in classes
                .iter()
                .map(|(value, _)| value)
                .chain(off)
                .chain(class_labels.iter().flat_map(|(key, label)| [key, label]))
                .chain(class_strokes.keys())
                .chain(class_fills.keys())
                .chain(other_label)
                .chain(expression)
                .chain(heading)
            {
                add(block(text.capacity()));
            }
        }
        Renderer::Graduated { class_labels, .. } => {
            for label in class_labels.values() {
                add(block(label.capacity()));
            }
        }
        _ => {}
    }
    bytes
}

fn shared_item_buffers(item: &crate::cmd::sharing::SharedItem) -> usize {
    let mut bytes = 0usize;
    let mut add = |cost| bytes = bytes.saturating_add(cost);
    for text in [&item.kind, &item.name, &item.source, &item.path] {
        add(block(text.capacity()));
    }
    if let Some(remote) = &item.remote {
        for text in [&remote.server, &remote.connection, &remote.dataset_key, &remote.project, &remote.map, &remote.analyzed]
            .into_iter()
            .chain(&remote.dataset_id)
        {
            add(block(text.capacity()));
        }
        add(vec_bytes(&remote.datasets));
        for d in &remote.datasets {
            for text in [&d.key, &d.reads, &d.layer, &d.project].into_iter().chain(&d.id) {
                add(block(text.capacity()));
            }
        }
    }
    bytes
}

fn shallow_buffer_bytes(project: &Project) -> usize {
    use rustgis_map::{layout::ElementKind, presentation::PageKind};

    let mut bytes = 0usize;
    let mut add = |cost| bytes = bytes.saturating_add(cost);
    add(vec_bytes(&project.maps));
    add(vec_bytes(&project.tables));
    for table in &project.tables {
        add(vec_bytes(&table.selection));
    }
    add(vec_bytes(&project.gp_history));
    add(vec_bytes(&project.layouts));
    add(vec_bytes(&project.folders));
    add(vec_bytes(&project.styles));
    add(vec_bytes(&project.ramps));
    add(vec_bytes(&project.tasks));
    add(vec_bytes(&project.models));
    add(vec_bytes(&project.model_revisions));
    add(vec_bytes(&project.workspaces));
    add(vec_bytes(&project.jobs));
    add(vec_bytes(&project.offline_areas));
    add(vec_bytes(&project.reports));
    add(vec_bytes(&project.presentations));
    add(vec_bytes(&project.notebooks));
    add(vec_bytes(&project.dl_models));
    add(vec_bytes(&project.shared));
    add(vec_bytes(&project.removed_shared));
    add(vec_bytes(&project.data_stores));
    add(vec_bytes(&project.read_notices));
    add(vec_bytes(&project.first_layer.pending));
    add(block(project.first_layer.considered.capacity().saturating_mul(size_of::<u64>())));
    for folder in &project.folders {
        add(block(folder.capacity()));
    }
    for ramp in &project.ramps {
        add(custom_ramp_buffers(ramp));
    }
    for workspace in &project.workspaces {
        add(vec_bytes(&workspace.images));
        for text in [&workspace.name, &workspace.kind, &workspace.method].into_iter().chain(&workspace.images) {
            add(block(text.capacity()));
        }
    }
    for job in &project.jobs {
        for text in [&job.name, &job.description, &job.status, &job.assigned] {
            add(block(text.capacity()));
        }
    }
    for report in &project.reports {
        for text in [&report.name, &report.title, &report.layer, &report.where_clause]
            .into_iter()
            .chain(&report.fields)
            .chain(&report.groups)
            .chain(&report.sort)
            .chain(&report.picture_field)
            .chain(&report.attachments_field)
        {
            add(block(text.capacity()));
        }
        add(vec_bytes(&report.fields));
        add(vec_bytes(&report.groups));
        add(vec_bytes(&report.stats));
        add(vec_bytes(&report.sections));
        for stat in &report.stats {
            add(block(stat.field.capacity()));
        }
        if let Some(chart) = &report.chart {
            add(block(chart.category.capacity()));
            add(chart.value.as_ref().map_or(0, |value| block(value.capacity())));
        }
        for section in &report.sections {
            use rustgis_map::report::Section;
            match section {
                Section::Page { title, text, .. } => {
                    add(block(title.capacity()));
                    add(block(text.capacity()));
                }
                Section::Layout { layout, .. } => add(block(layout.capacity())),
                Section::Related { report } => add(block(report.capacity())),
                Section::Subreport { relationship, fields } => {
                    add(block(relationship.capacity()));
                    add(vec_bytes(fields));
                    for field in fields {
                        add(block(field.capacity()));
                    }
                }
            }
        }
    }
    for item in &project.shared {
        add(shared_item_buffers(item));
    }
    for store in &project.data_stores {
        add(block(store.name.capacity()));
        add(block(store.path.capacity()));
    }
    for area in &project.offline_areas {
        add(vec_bytes(&area.returned));
        add(vec_bytes(&area.conflicts));
        add(tree_bytes(&area.ids));
    }
    for style in &project.styles {
        add(block(style.name.capacity()));
        add(renderer_buffers(&style.renderer));
        add(labeling_buffers(&style.labels));
    }
    for record in &project.gp_history {
        add(block(record.tool.capacity()));
        add(block(record.id.capacity()));
        add(record.command.as_ref().map_or(0, |(id, _)| block(id.capacity())));
        add(vec_bytes(&record.messages));
        add(vec_bytes(&record.outputs));
        for text in record.messages.iter().chain(&record.outputs) {
            add(block(text.capacity()));
        }
    }
    for task in &project.tasks {
        add(block(task.name.capacity()));
        add(block(task.description.capacity()));
        add(vec_bytes(&task.steps));
        for step in &task.steps {
            for text in [&step.title, &step.instructions, &step.command] {
                add(block(text.capacity()));
            }
        }
    }
    for (name, _) in &project.model_revisions {
        add(block(name.capacity()));
    }
    for model in &project.models {
        add(block(model.name.capacity()));
        add(vec_bytes(&model.steps));
        for step in &model.steps {
            add(block(step.tool.capacity()));
        }
        if let Some(graph) = &model.graph {
            add(vec_bytes(&graph.nodes));
            add(vec_bytes(&graph.edges));
            for node in &graph.nodes {
                for text in std::iter::once(&node.id).chain(&node.layer).chain(&node.tool).chain(&node.name) {
                    add(block(text.capacity()));
                }
            }
            for edge in &graph.edges {
                for text in [&edge.from, &edge.from_port, &edge.to, &edge.to_port] {
                    add(block(text.capacity()));
                }
            }
        }
    }
    add(project.thumbnail.as_ref().map_or(0, |image| block(image.capacity())));
    let maps = || project.maps.iter().chain(project.offline_areas.iter().map(|area| &area.data));
    for map in maps() {
        add(vec_bytes(&map.layers));
        add(vec_bytes(&map.service_groups));
        add(vec_bytes(&map.groups));
        add(vec_bytes(&map.tiles));
        add(vec_bytes(&map.bookmarks));
        add(vec_bytes(&map.themes));
        for theme in &map.themes {
            add(block(theme.name.capacity()));
            add(vec_bytes(&theme.layers));
            add(vec_bytes(&theme.groups));
            add(vec_bytes(&theme.tiles));
            for tile in &theme.tiles {
                add(block(tile.name.capacity()));
            }
        }
        add(vec_bytes(&map.animation));
        add(vec_bytes(&map.editing.relationships));
        add(vec_bytes(&map.editing.topology));
        add(map.label_lock.as_ref().map_or(0, vec_bytes));
        add(block(map.label_lock_line_anchors.capacity().saturating_mul(size_of::<(rustgis_map::LabelKey, rustgis_geom::Coord)>())));
        for group in &map.groups {
            add(vec_bytes(&group.children));
        }
        for group in &map.service_groups {
            add(vec_bytes(&group.children));
        }
        add(block(map.name.capacity()));
        add(map.thumbnail.as_ref().map_or(0, |image| block(image.capacity())));
        for layer in &map.layers {
            add(block(layer.name.capacity()));
            add(vec_bytes(&layer.selection));
            add(vec_bytes(&layer.display_filters));
            add(vec_bytes(&layer.line_strokes));
            add(vec_bytes(&layer.fill_layers));
            add(renderer_buffers(&layer.renderer));
            add(labeling_buffers(&layer.labels));
        }
    }
    for dataset in
        maps().flat_map(|map| map.layers.iter().map(|layer| &layer.dataset)).chain(project.tables.iter().map(|table| &table.dataset))
    {
        add(block(dataset.name.capacity()));
        add(vec_bytes(&dataset.fields));
        for field in &dataset.fields {
            add(block(field.name.capacity()));
            add(field.alias.as_ref().map_or(0, |alias| block(alias.capacity())));
        }
    }
    for layout in &project.layouts {
        add(vec_bytes(&layout.elements));
        add(vec_bytes(&layout.guides.x));
        add(vec_bytes(&layout.guides.y));
    }
    for element in project.layouts.iter().flat_map(|layout| &layout.elements) {
        if let ElementKind::Picture { image: payload, .. } | ElementKind::Text { text: payload, .. } = &element.kind {
            add(block(payload.capacity()));
        }
    }
    for presentation in &project.presentations {
        add(vec_bytes(&presentation.pages));
    }
    for page in project.presentations.iter().flat_map(|presentation| &presentation.pages) {
        add(block(page.notes.capacity()));
        match &page.kind {
            PageKind::Image { image: payload, .. } | PageKind::Blank { text: payload, .. } => add(block(payload.capacity())),
            PageKind::Video { poster: Some(image), .. } => add(block(image.capacity())),
            _ => {}
        }
    }
    for notebook in &project.notebooks {
        add(vec_bytes(&notebook.cells));
    }
    for cell in project.notebooks.iter().flat_map(|notebook| &notebook.cells) {
        add(block(cell.source.capacity()));
        add(cell.output.as_ref().map_or(0, |text| block(text.capacity())));
    }
    for model in &project.dl_models {
        let model = &model.model;
        add(vec_bytes(&model.bands));
        add(vec_bytes(&model.layers));
        let weights = [&model.mean, &model.std].into_iter().chain(model.layers.iter().flat_map(|layer| [&layer.w, &layer.b]));
        for buffer in weights {
            add(vec_bytes(buffer));
        }
    }
    bytes
}

#[cfg(test)]
thread_local! {
    static PARAMETER_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn owned_parameter_bytes(project: &Project) -> usize {
    #[cfg(test)]
    PARAMETER_WALKS.with(|walks| walks.set(walks.get() + 1));
    let model_params = project.models.iter().flat_map(|model| {
        model.steps.iter().map(|step| &step.params).chain(model.graph.iter().flat_map(|graph| graph.nodes.iter().map(|node| &node.params)))
    });
    let task_params = project.tasks.iter().flat_map(|task| task.steps.iter().map(|step| &step.params));
    let gp_params =
        project.gp_history.iter().flat_map(|record| std::iter::once(&record.params).chain(record.command.iter().map(|(_, params)| params)));
    model_params.chain(task_params).chain(gp_params).fold(0usize, |total, params| total.saturating_add(json_heap_bytes(params)))
}

/// Estimate each owned JSON allocation. The iterator stack grows with nesting depth.
fn json_heap_bytes(value: &serde_json::Value) -> usize {
    use serde_json::Value;

    enum Children<'a> {
        Array(std::slice::Iter<'a, Value>),
        Object(serde_json::map::Iter<'a>),
    }

    let mut pending = Vec::new();
    let mut next = Some(value);
    let mut bytes = 0usize;
    loop {
        match next.take() {
            Some(Value::String(text)) => bytes = bytes.saturating_add(block(text.capacity())),
            Some(Value::Array(values)) => {
                bytes = bytes.saturating_add(vec_bytes(values));
                pending.push(Children::Array(values.iter()));
            }
            Some(Value::Object(values)) => {
                bytes = bytes.saturating_add(block(values.len().saturating_mul(size_of::<(String, Value)>())));
                pending.push(Children::Object(values.iter()));
            }
            _ => {}
        }
        let Some(children) = pending.last_mut() else { return bytes };
        next = match children {
            Children::Array(values) => values.next(),
            Children::Object(values) => values.next().map(|(key, value)| {
                bytes = bytes.saturating_add(block(key.capacity()));
                value
            }),
        };
        if next.is_none() {
            pending.pop();
        }
    }
}

/// Weak registrations let the budget count a queued reader without keeping its rows alive.
#[derive(Clone, Default)]
pub(crate) struct Readers(Arc<Mutex<Vec<Weak<Allocations>>>>);

/// Kept beside a reader's strong row snapshots, through queueing, execution and replay.
#[derive(Clone)]
pub(crate) struct ReadRows {
    _allocations: Arc<Allocations>,
}

impl Readers {
    /// Records identities only; preparing a reader never visits feature contents.
    pub(crate) fn retain(&self, allocations: Allocations) -> ReadRows {
        let allocations = Arc::new(allocations);
        let mut readers = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        readers.retain(|reader| reader.strong_count() > 0);
        readers.push(Arc::downgrade(&allocations));
        ReadRows { _allocations: allocations }
    }

    fn allocations(&self) -> Allocations {
        let mut readers = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        readers.retain(|reader| reader.strong_count() > 0);
        readers.iter().filter_map(Weak::upgrade).flat_map(|rows| rows.as_ref().clone()).collect()
    }
}

pub(crate) struct Budget {
    pub(crate) limit: usize,
    // Command dispatch also runs post-command maintenance, which can record a second step.
    pub(crate) deferred: bool,
    // Dropping steps is said once a project: past the budget every further edit drops one, and
    // a message each time would only repeat the first. Another project says it again.
    said: bool,
    // Reaching the step ceiling is a separate reason to say history was dropped.
    ceiling_said: bool,
    /// The computer's memory the check before an edit plans with ([`rustgis_data::memory::physical`];
    /// tests pass fixed amounts). `None`: not known, as in the browser, and nothing is checked.
    pub(crate) memory: Option<u64>,
    // Dropping steps to make room for an edit is said once a project, as `said` is.
    room_said: bool,
    // The copies of background edits not landed yet ([`Budget::reserve`]).
    in_flight: Arc<AtomicU64>,
    // This session's part of what the process holds ([`Budget::publish`]).
    holding: rustgis_data::memory::Holding,
    /// What the computer has free now ([`rustgis_data::memory::available`]; tests pass fixed
    /// amounts). `None`: not known, and only [`Self::memory`] bounds an edit's copy.
    pub(crate) free: fn() -> Option<u64>,
    // Keeping the weak key prevents address reuse while its estimate is cached, without keeping
    // the rows themselves alive. Copy-on-write gives changed rows a different key.
    estimates: HashMap<usize, (Key, usize)>,
    readers: Readers,
    live_parameters: Option<(u64, usize)>,
    /// The project's named checkpoints (#4884), oldest first: kept here to be counted with what
    /// the session holds.
    pub(crate) checkpoints: Vec<Checkpoint>,
    /// Those dropped since the session last said so.
    pub(crate) dropped_checkpoints: Vec<String>,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            limit: rustgis_data::memory::undo_history(),
            deferred: false,
            said: false,
            ceiling_said: false,
            memory: rustgis_data::memory::physical(),
            room_said: false,
            in_flight: Arc::default(),
            holding: rustgis_data::memory::Holding::default(),
            // Unit tests here don't depend on what else runs; they set it where they test it.
            free: if cfg!(test) { || None } else { rustgis_data::memory::available },
            estimates: HashMap::new(),
            readers: Readers::default(),
            live_parameters: None,
            checkpoints: Vec::new(),
            dropped_checkpoints: Vec::new(),
        }
    }
}

impl Budget {
    pub(crate) fn clear(&mut self) {
        let retained: HashSet<_> = self.readers.allocations().iter().map(Piece::id).collect();
        // Clearing history must not discard the cached measurement of reader-only old rows.
        self.estimates.retain(|id, (key, _)| retained.contains(id) && key.is_held());
        self.said = false;
        self.ceiling_said = false;
        self.room_said = false;
        self.invalidate_live_parameters();
    }

    pub(crate) fn invalidate_live_parameters(&mut self) {
        self.live_parameters = None;
    }

    /// Keep a contiguous history around the current state. Count each step's record and its
    /// rows and rasters (pixels and embedded files). Count each shared data allocation only at its
    /// highest-priority owner, with no charge for data the open project or a queued reader holds.
    pub(crate) fn trim(&mut self, live: &Project, undo: &mut Vec<Step>, redo: &mut Vec<Step>) -> Option<NoticeText> {
        let mut seen: HashSet<_> = rows(live).flat_map(Features::pieces).map(|piece| piece.id()).collect();
        seen.extend(self.readers.allocations().iter().map(Piece::id));
        // Data the open project already holds costs history nothing (#2908).
        let mut shared_seen = HashSet::new();
        shared_bytes(std::iter::once(live), &mut shared_seen);
        let mut used = 0u64;
        let undo_protected = usize::from(!undo.is_empty());
        let mut account = |step: &Step| {
            let rows = self.private_bytes(&step.8.rows, &mut seen) as u64;
            used = used
                .saturating_add(step_bytes(step) as u64)
                .saturating_add(rows)
                .saturating_add(shared_bytes(std::iter::once(&step.0), &mut shared_seen));
            used <= self.limit as u64
        };

        // Work in reverse eviction order. Keep the newest undo even if it alone exceeds the
        // limit, then the nearest redos, then as many older undos as will fit.
        if let Some(newest) = undo.last() {
            account(newest);
        }
        let remaining = MAX_HISTORY_STEPS - undo_protected;
        let redo_keep = redo.iter().rev().take(remaining).take_while(|step| account(step)).count();
        let undo_keep = if redo_keep == redo.len() {
            undo_protected + undo.iter().rev().skip(undo_protected).take(remaining - redo_keep).take_while(|step| account(step)).count()
        } else {
            undo_protected
        };

        let undo_drop = undo.len() - undo_keep;
        let redo_drop = redo.len() - redo_keep;
        undo.drain(..undo_drop);
        redo.drain(..redo_drop);
        seen.extend(self.checkpoints.iter().flat_map(|c| c.memory.rows.iter()).map(Piece::id));
        self.estimates.retain(|id, (key, _)| seen.contains(id) && key.is_held());
        if undo_drop + redo_drop == 0 {
            return None;
        }
        if used > self.limit as u64 {
            let template = "Undo history is limited by memory: older steps are dropped as you edit, keeping Undo and Redo to about {limit}. The newest step is always kept.";
            (!std::mem::replace(&mut self.said, true))
                .then(|| NoticeText::format(template, [("limit", size_said(self.limit as u64).into())]))
        } else {
            (!std::mem::replace(&mut self.ceiling_said, true)).then(|| {
                NoticeText::format(
                    "Undo and Redo keep up to {limit} steps. Older steps were dropped.",
                    [("limit", MAX_HISTORY_STEPS.to_string().into())],
                )
            })
        }
    }

    /// What the session holds (#2431 fix 3): history records and their allocation keys, owned
    /// buffers, rows and rasters of the open project and history, and rows queued readers keep.
    /// Count shared allocations once. Cached row estimates avoid walking the rows.
    #[cfg(test)]
    pub(crate) fn held(&mut self, live: &Project, undo: &[Step], redo: &[Step]) -> u64 {
        self.held_with_live_buffers(live, undo, redo, owned_buffer_bytes(live))
    }

    fn held_with_live_buffers(&mut self, live: &Project, undo: &[Step], redo: &[Step], live_buffers: usize) -> u64 {
        let mut seen = HashSet::new();
        let mut bytes = live_buffers.saturating_add(self.private_bytes(&allocations(live), &mut seen));
        for step in undo.iter().chain(redo) {
            bytes = bytes.saturating_add(step_bytes(step)).saturating_add(self.private_bytes(&step.8.rows, &mut seen));
        }
        bytes = bytes.saturating_add(self.private_bytes(&self.readers.allocations(), &mut seen));
        let kept = std::mem::take(&mut self.checkpoints);
        for checkpoint in &kept {
            bytes = bytes.saturating_add(self.checkpoint_bytes(checkpoint, &mut seen));
        }
        let projects = std::iter::once(live).chain(undo.iter().chain(redo).map(|step| &step.0)).chain(kept.iter().map(|c| &c.project));
        let total = (bytes as u64).saturating_add(shared_bytes(projects, &mut HashSet::new()));
        self.checkpoints = kept;
        total
    }

    /// A checkpoint's record and the rows not yet `seen`, rasters apart.
    fn checkpoint_bytes(&mut self, checkpoint: &Checkpoint, seen: &mut HashSet<usize>) -> usize {
        size_of::<Checkpoint>()
            .saturating_add(key_buffer_bytes(&checkpoint.memory.rows))
            .saturating_add(checkpoint.memory.owned_bytes)
            .saturating_add(self.private_bytes(&checkpoint.memory.rows, seen))
    }

    /// What each checkpoint holds that the open project doesn't, in their order. Data two of them
    /// share is charged to the newer one.
    pub(crate) fn checkpoint_sizes(&mut self, live: &Project) -> Vec<u64> {
        let mut seen: HashSet<_> = rows(live).flat_map(Features::pieces).map(|piece| piece.id()).collect();
        let mut shared_seen = HashSet::new();
        shared_bytes(std::iter::once(live), &mut shared_seen);
        let kept = std::mem::take(&mut self.checkpoints);
        let mut sizes: Vec<u64> = kept
            .iter()
            .rev()
            .map(|c| {
                let bytes = self.checkpoint_bytes(c, &mut seen) as u64;
                bytes.saturating_add(shared_bytes(std::iter::once(&c.project), &mut shared_seen))
            })
            .collect();
        sizes.reverse();
        self.checkpoints = kept;
        sizes
    }

    /// Drops the oldest checkpoints past [`MAX_CHECKPOINTS`] or the Undo budget, which they have
    /// to themselves. The newest is always kept, as the newest Undo step is.
    pub(crate) fn trim_checkpoints(&mut self, live: &Project) {
        if self.checkpoints.is_empty() {
            return;
        }
        let over = self.checkpoints.len().saturating_sub(MAX_CHECKPOINTS);
        self.dropped_checkpoints.extend(self.checkpoints.drain(..over).map(|c| c.name));
        let sizes = self.checkpoint_sizes(live);
        let mut used = 0u64;
        let keep = sizes
            .iter()
            .rev()
            .enumerate()
            .take_while(|(newer, bytes)| {
                used = used.saturating_add(**bytes);
                *newer == 0 || used <= self.limit as u64
            })
            .count();
        let drop = self.checkpoints.len() - keep;
        self.dropped_checkpoints.extend(self.checkpoints.drain(..drop).map(|c| c.name));
    }

    fn live_buffer_bytes(&mut self, live: &Project, state: u64) -> usize {
        let parameters = match self.live_parameters {
            Some((cached_state, bytes)) if cached_state == state => bytes,
            _ => {
                let bytes = owned_parameter_bytes(live);
                self.live_parameters = Some((state, bytes));
                bytes
            }
        };
        // Selection and thumbnail buffers can change without advancing the undo state.
        shallow_buffer_bytes(live).saturating_add(parameters)
    }

    /// Says what the session holds to the process-wide figure the memory limits
    /// plan with ([`rustgis_data::memory::planned`], #2431 fix 3), after each command. Copies still
    /// being made count through their [`Reservation`]s. Nothing is measured where the memory isn't
    /// known (the browser), as no limit follows it there.
    pub(crate) fn publish(&mut self, live: &Project, undo: &[Step], redo: &[Step], state: u64) {
        if let Some(memory) = self.memory {
            // An estimate beyond physical memory already leaves no room in the planner.
            let live_buffers = self.live_buffer_bytes(live, state);
            let held = self.held_with_live_buffers(live, undo, redo, live_buffers).min(memory);
            self.holding.set(held);
            // Estimates of rows nothing holds any more go, as `trim` does, which runs only when the
            // history moves: a command that replaces rows without a step would otherwise leave them.
            self.estimates.retain(|_, (key, _)| key.is_held());
        }
    }

    /// Whether an edit copying `copy` bytes of rows fits beside what is held now and `beside` bytes
    /// more (reads kept for tools, which aren't part of what is held), with no history set aside:
    /// [`Budget::make_room`]'s first check. Always where the memory isn't known.
    pub(crate) fn fits_as_is(&mut self, live: &Project, undo: &[Step], redo: &[Step], copy: u64, beside: u64, state: u64) -> bool {
        let Some(memory) = self.memory else { return true };
        let Some(usable) = rustgis_data::memory::usable(Some(memory)) else { return true };
        let running = self.in_flight.load(Ordering::Relaxed);
        let free = (self.free)();
        let live_buffers = self.live_buffer_bytes(live, state);
        let held = self.held_with_live_buffers(live, undo, redo, live_buffers);
        copy_fits(usable, running, rustgis_data::memory::margin(memory), free, held.saturating_add(beside), copy)
    }

    /// Makes room for an edit that copies `copy` bytes of rows (#2431 fix 3): when what the session
    /// holds, the copies of edits still running in the background and this copy pass the memory
    /// it plans to use ([`rustgis_data::memory::usable`]), or the copy passes what the computer has
    /// free now less [`rustgis_data::memory::margin`] (other programs use the rest), history is set
    /// aside until they fit. What is set aside counts as free for the copy, before the margin is
    /// taken off: its memory goes back to RustGIS's allocator, which the copy then reuses, not to
    /// the system. Copies of other edits still running count against what is free only once they
    /// have allocated it. Redo is set aside first, farthest first, as the edit clears it anyway,
    /// then Undo, oldest first. What is set aside is freed just before the edit copies, or given
    /// back if it never does ([`Session::put_back`](crate::Session)), and counted as held until
    /// then. `Err` gives what is held and the memory planned for, with the history left as it is,
    /// when the copy wouldn't fit even with the history gone.
    /// The smaller Calculate Field estimate only admits edits that fit alongside retained history,
    /// because evaluation and writes can still be cancelled or refused.
    /// The returned byte count is the estimate actually used.
    pub(crate) fn make_room(
        &mut self,
        live: &Project,
        undo: &mut Vec<Step>,
        redo: &mut Vec<Step>,
        copy: u64,
        calculation: impl FnOnce(&mut Self, u64) -> rustgis_data::Result<Option<u64>>,
        state: u64,
    ) -> Result<(Option<Aside>, u64), RoomError> {
        let Some(memory) = self.memory else { return Ok((None, copy)) };
        let Some(usable) = rustgis_data::memory::usable(Some(memory)) else { return Ok((None, copy)) };
        let running = self.in_flight.load(Ordering::Relaxed);
        let free = (self.free)();
        let margin = rustgis_data::memory::margin(memory);
        // The open project does not change while steps are set aside.
        let live_buffers = self.live_buffer_bytes(live, state);
        let before = self.held_with_live_buffers(live, undo, redo, live_buffers);
        let planned = |held: u64, bytes: u64| held.saturating_add(running).saturating_add(bytes) <= usable;
        // What is set aside is added to what is free before the margin is taken off, so it
        // doesn't make up for less free than the margin.
        let fits = |held: u64, bytes: u64| {
            copy_fits(usable, running, margin, free.map(|free| free.saturating_add(before.saturating_sub(held))), held, bytes)
        };
        if fits(before, copy) {
            return Ok((None, copy));
        }
        // The largest copy that fits beside everything held now.
        let room = usable.saturating_sub(before.saturating_add(running));
        let room = free.map_or(room, |free| room.min(free.saturating_sub(margin)));
        // The Undo snapshot also clones the live project's owned buffers, including selections.
        let snapshot = live_buffers as u64;
        let below = copy.min(room.saturating_add(1)).saturating_sub(snapshot);
        if below > 0
            && let Some(bytes) = calculation(self, below).map_err(RoomError::Estimate)?
            && bytes < below
        {
            return Ok((None, bytes.saturating_add(snapshot)));
        }
        let mut open = self.held_with_live_buffers(live, &[], &[], live_buffers);
        if !fits(open, copy) {
            // Checkpoints go before an edit is refused, but only where that makes room for it.
            let kept = std::mem::take(&mut self.checkpoints);
            let without = self.held_with_live_buffers(live, &[], &[], live_buffers);
            self.checkpoints = kept;
            if !fits(without, copy) {
                let free = if planned(without, copy) { free } else { None };
                return Err(RoomError::NoRoom { held: without.saturating_add(running), usable, free });
            }
            while !fits(open, copy) && !self.checkpoints.is_empty() {
                self.dropped_checkpoints.push(self.checkpoints.remove(0).name);
                open = self.held_with_live_buffers(live, &[], &[], live_buffers);
            }
        }
        let history_before = self.held_with_live_buffers(live, undo, redo, live_buffers);
        let room = usable.saturating_sub(history_before.saturating_add(running));
        let room = free.map_or(room, |free| room.min(free.saturating_add(before.saturating_sub(history_before)).saturating_sub(margin)));
        let mut aside = Aside { room, ..Aside::default() };
        while !fits(self.held_with_live_buffers(live, undo, redo, live_buffers), copy) {
            if !redo.is_empty() {
                aside.redo.push(redo.remove(0));
            } else if undo.is_empty() {
                break;
            } else {
                aside.undo.push(undo.remove(0));
            }
        }
        let after = self.held_with_live_buffers(live, undo, redo, live_buffers);
        aside.held = Some(self.reserve(history_before.saturating_sub(after)));
        Ok((Some(aside).filter(|aside| aside.len() > 0), copy))
    }

    /// Checks whether `copy` bytes can fit once older history is set aside, without mutating
    /// `undo` or `redo`. Matches the `NoRoom` refusal condition of [`Self::make_room`].
    pub(crate) fn can_fit(&mut self, live: &Project, undo: &[Step], redo: &[Step], copy: u64, state: u64) -> Result<(), RoomError> {
        let Some(memory) = self.memory else { return Ok(()) };
        let Some(usable) = rustgis_data::memory::usable(Some(memory)) else { return Ok(()) };
        let running = self.in_flight.load(Ordering::Relaxed);
        let free = (self.free)();
        let margin = rustgis_data::memory::margin(memory);
        let live_buffers = self.live_buffer_bytes(live, state);
        let before = self.held_with_live_buffers(live, undo, redo, live_buffers);
        let planned = |held: u64, bytes: u64| held.saturating_add(running).saturating_add(bytes) <= usable;
        let fits = |held: u64, bytes: u64| {
            copy_fits(usable, running, margin, free.map(|free| free.saturating_add(before.saturating_sub(held))), held, bytes)
        };
        if fits(before, copy) {
            return Ok(());
        }
        // Checkpoints would be dropped for it ([`Self::make_room`]).
        let kept = std::mem::take(&mut self.checkpoints);
        let open = self.held_with_live_buffers(live, &[], &[], live_buffers);
        self.checkpoints = kept;
        if !fits(open, copy) {
            let free = if planned(open, copy) { free } else { None };
            return Err(RoomError::NoRoom { held: open.saturating_add(running), usable, free });
        }
        Ok(())
    }

    /// Whether dropping steps to make room is to be said: once a project.
    pub(crate) fn say_room(&mut self) -> bool {
        !std::mem::replace(&mut self.room_said, true)
    }

    /// Counts `bytes` as held until the reservation is dropped: the copy an edit running in the
    /// background makes, until it lands (and the project holds it) or is abandoned.
    pub(crate) fn reserve(&self, bytes: u64) -> Reservation {
        self.in_flight.fetch_add(bytes, Ordering::Relaxed);
        Reservation { in_flight: Arc::clone(&self.in_flight), bytes, _held: rustgis_data::memory::Holding::of(bytes) }
    }

    /// Shared with script workers, so their retained inputs stay in the initiating budget.
    pub(crate) fn readers(&self) -> Readers {
        self.readers.clone()
    }

    /// Joins the initiating session's registry without charging a shared copy independently.
    pub(crate) fn use_readers(&mut self, readers: Readers) {
        self.readers = readers;
    }

    /// The size of `features`' rows: the most an edit of them copies while a snapshot shares
    /// them (one that rewrites every column, or removes rows, which rebuilds a chunk kept as
    /// numbers as values: [`Piece::rebuilt_bytes`]); an edit of some values copies only their parts.
    pub(crate) fn rows_bytes(&mut self, features: &Features) -> u64 {
        let mut seen = HashSet::new();
        features.pieces().fold(0usize, |sum, key| {
            if !seen.insert(key.id()) {
                return sum;
            }
            sum.saturating_add(self.piece_bytes(&key).max(key.rebuilt_bytes()))
        }) as u64
    }

    /// Cached allocation size of a shared chunk, including heap storage owned by its cells.
    pub(crate) fn piece_bytes(&mut self, key: &Piece) -> usize {
        self.estimates
            .entry(key.id())
            .or_insert_with(|| {
                let bytes = key.measure(block);
                (key.clone(), bytes)
            })
            .1
    }

    /// Measure only history-owned allocations with no cached estimate. The other work visits
    /// cached allocation identities, independent of the number of rows.
    fn private_bytes(&mut self, allocations: &Allocations, seen: &mut HashSet<usize>) -> usize {
        allocations.iter().fold(0, |sum, key| {
            let id = key.id();
            if !seen.insert(id) {
                return sum;
            }
            sum.saturating_add(self.piece_bytes(key))
        })
    }
}

/// Whether a copy of `bytes` fits beside `held` and the copies `running`, within the `usable` memory
/// RustGIS plans to use and what is `free` (`None`: not known) less the `margin`.
fn copy_fits(usable: u64, running: u64, margin: u64, free: Option<u64>, held: u64, bytes: u64) -> bool {
    held.saturating_add(running).saturating_add(bytes) <= usable && free.is_none_or(|free| bytes <= free.saturating_sub(margin))
}

/// Undo and Redo steps set aside to make room for an edit ([`Budget::make_room`]), oldest first.
#[derive(Default)]
pub(crate) struct Aside {
    pub(crate) undo: Vec<Step>,
    pub(crate) redo: Vec<Step>,
    /// The steps' own memory, still held until they are freed or put back: counted by the checks
    /// of other edits meanwhile.
    held: Option<Reservation>,
    /// The copy that fitted without them: the steps are freed only once the edit's copies pass it
    /// ([`rustgis_data::before_rows_copy_past`]), since an edit copies only the parts it changes.
    pub(crate) room: u64,
}

impl Aside {
    pub(crate) fn len(&self) -> usize {
        self.undo.len() + self.redo.len()
    }
}

/// Steps set aside, shared with the hook that frees them just before the edit copies rows, on
/// whichever thread it runs.
pub(crate) type AsideSlot = Arc<Mutex<Option<Aside>>>;

/// The hook [`rustgis_data::before_rows_copy`] calls: frees the steps in `slot`.
pub(crate) fn free_on_copy(slot: &AsideSlot) -> Box<dyn FnOnce()> {
    let slot = Arc::clone(slot);
    Box::new(move || drop(slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()))
}

/// Before a copy starts, its estimate was interrupted or the full copy could not fit.
pub(crate) enum RoomError {
    Estimate(rustgis_data::DataError),
    NoRoom { held: u64, usable: u64, free: Option<u64> },
}

/// A background edit's copy, counted as held while it runs ([`Budget::reserve`]).
pub struct Reservation {
    in_flight: Arc<AtomicU64>,
    bytes: u64,
    // Counted in what the process holds too, for the limits (#2431), until dropped.
    _held: rustgis_data::memory::Holding,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        // Only what `reserve` added is taken away, so this never goes below zero.
        self.in_flight.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

/// Count each shared allocation once across `projects`, leaving out those already in `seen`.
/// This includes removed shares, raster pixels and embedded files, north arrow SVG text, and
/// the layers' exclusion tables for Needs attention.
fn shared_bytes<'a>(projects: impl Iterator<Item = &'a Project>, seen: &mut HashSet<usize>) -> u64 {
    let mut bytes = 0u64;
    let projects: Vec<&Project> = projects.collect();
    for item in projects.iter().flat_map(|project| &project.removed_shared) {
        if seen.insert(Arc::as_ptr(item) as usize) {
            // The Arc's two reference counts and item share an allocation.
            let record = block(2 * size_of::<usize>() + std::mem::size_of_val(item.as_ref()));
            bytes = bytes.saturating_add(record.saturating_add(shared_item_buffers(item)) as u64);
        }
    }
    let arrows = projects.iter().flat_map(|project| &project.layouts).flat_map(|layout| &layout.elements).filter_map(|e| match &e.kind {
        rustgis_map::layout::ElementKind::NorthArrow { svg: Some(text), .. } => Some(text),
        _ => None,
    });
    for text in arrows {
        if seen.insert(std::sync::Arc::as_ptr(text).cast::<u8>() as usize) {
            bytes = bytes.saturating_add(block(text.len()) as u64);
        }
    }
    let layers = projects
        .into_iter()
        .flat_map(|project| project.maps.iter().chain(project.offline_areas.iter().map(|area| &area.data)))
        .flat_map(|map| map.layers.iter());
    for layer in layers {
        let exclusions = &layer.exclusions;
        if !exclusions.is_empty() && seen.insert(exclusions.allocation()) {
            bytes = bytes.saturating_add(exclusions.held_bytes() as u64);
        }
        let Some(raster) = layer.raster.as_ref() else { continue };
        // By the cells' allocation, not the raster's: a scan moved or renamed shares its cells with the raster Undo keeps.
        if let Some(data) = raster.preview_ok("counting the resident allocation").filter(|data| seen.insert(data.bands.allocation())) {
            let pixels = data.bands.iter().fold(0usize, |n, band| n.saturating_add(band.data.capacity().saturating_mul(size_of::<f32>())));
            bytes = bytes.saturating_add(pixels as u64);
        }
        if let Some(file) = raster.embedded.as_ref().filter(|file| seen.insert(std::sync::Arc::as_ptr(file) as usize)) {
            bytes = bytes.saturating_add(file.capacity() as u64);
        }
    }
    bytes
}

/// A size as notices say it: GiB or MiB to one decimal, or bytes.
pub(crate) fn size_said(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.1} GiB", bytes as f64 / (1_u64 << 30) as f64)
    } else if bytes >= 1 << 20 {
        format!("{:.1} MiB", bytes as f64 / (1_u64 << 20) as f64)
    } else {
        format!("{bytes} B")
    }
}

/// Records identities once when the snapshot enters history or has a reservation removed.
pub(crate) fn allocations(project: &Project) -> Allocations {
    rows(project).flat_map(Features::pieces).collect()
}

fn rows(project: &Project) -> impl Iterator<Item = &Features> {
    project
        .maps
        .iter()
        .chain(project.offline_areas.iter().map(|area| &area.data))
        .flat_map(|map| map.layers.iter().map(|layer| &layer.dataset.features))
        .chain(project.tables.iter().map(|table| &table.dataset.features))
        .filter(|features| !features.is_empty())
}

pub(crate) use rustgis_data::memory::allocation_block as block;

#[cfg(test)]
mod tests {
    use super::{Allocations, STEP_BYTES, allocations, key_buffer_bytes, owned_buffer_bytes};
    use crate::Session;
    use rustgis_data::{Dataset, Features, Field, FieldType, GeometryType, Value};
    use serde_json::json;

    fn snapshot_overhead(session: &Session) -> usize {
        STEP_BYTES + key_buffer_bytes(&allocations(&session.project)) + owned_buffer_bytes(&session.project)
    }

    fn session(text_len: usize) -> Session {
        let mut session = Session::new(crate::Project::default());
        let mut data = Dataset::new("rows", GeometryType::Point, vec![Field::new("text", FieldType::Text)]);
        data.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))), vec![Value::Text("a".repeat(text_len))]);
        session.map_mut().add_layer(rustgis_map::Layer::new(0, data));
        session.undo_memory.limit = (2 << 10) + 2 * snapshot_overhead(&session);
        // What the computer has free is left out unless a test sets it, so tests don't depend on
        // what else runs.
        session.undo_memory.free = || None;
        session
    }

    fn edit(session: &mut Session, text: &str) {
        session.run("edit.setValue", &json!({"layer": "rows", "row": 0, "field": "text", "value": text})).unwrap();
    }

    fn value(session: &Session) -> &Value {
        &session.map().layer_by_name("rows").unwrap().dataset.features[0].attrs[0]
    }

    #[test]
    fn small_edits_can_be_undone_past_forty_steps() {
        let mut session = session(1);
        session.undo_memory.limit = 256 << 20;
        for n in 0..45 {
            edit(&mut session, &n.to_string());
        }
        assert_eq!(session.undo_depth(), 45);
        for _ in 0..45 {
            session.run("edit.undo", &json!({})).unwrap();
        }
        assert_eq!(value(&session), &Value::Text("a".into()));
        assert!(!session.can_undo());
        for _ in 0..45 {
            session.run("edit.redo", &json!({})).unwrap();
        }
        assert_eq!(value(&session), &Value::Text("44".into()));
        assert!(!session.can_redo());
    }

    #[test]
    fn history_keeps_only_the_latest_two_hundred_small_edits() {
        let mut session = session(1);
        session.undo_memory.limit = 256 << 20;
        let mark = session.notice_mark();
        for n in 0..200 {
            edit(&mut session, &n.to_string());
        }
        assert_eq!(session.undo_depth(), 200);
        assert!(session.notices_since(mark).is_empty());
        edit(&mut session, "200");
        assert_eq!(session.undo_depth(), 200);
        let notices = session.notices_since(mark);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert_eq!(notices[0].text, "Undo and Redo keep up to 200 steps. Older steps were dropped.");
        assert_eq!(notices[0].loss(), None);
        let mark = session.notice_mark();
        edit(&mut session, "201");
        assert!(session.notices_since(mark).is_empty());
        for _ in 0..200 {
            session.run("edit.undo", &json!({})).unwrap();
        }
        // The first two snapshots contain "a" and "0"; the ceiling dropped both.
        assert_eq!(value(&session), &Value::Text("1".into()));
        assert!(!session.can_undo());
        assert_eq!(session.redo.len(), 200);
    }

    #[test]
    fn a_large_selection_counts_in_held_and_can_trim_history() {
        let mut session = session(1);
        let layer = session.map_mut().layers.first_mut().unwrap();
        for _ in 1..4096 {
            layer.dataset.push(None, vec![Value::Null]);
        }
        layer.selection = (0..4096).collect();
        let selection_bytes = layer.selection.len() * std::mem::size_of::<usize>();
        session.undo_memory.limit = selection_bytes + selection_bytes / 2;

        let mark = session.notice_mark();
        session.run("layer.visibility", &json!({"layer": "rows", "visible": false})).unwrap();
        assert!(session.notices_since(mark).is_empty());
        let open = session.undo_memory.held(&session.project, &[], &[]);
        let held = session.undo_memory.held(&session.project, &session.undo, &[]);
        assert!(held - open >= selection_bytes as u64);

        session.run("layer.visibility", &json!({"layer": "rows", "visible": true})).unwrap();
        assert_eq!(session.undo_depth(), 1);
        let notices = session.notices_since(mark);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].text.starts_with("Undo history is limited by memory"));
    }

    #[test]
    fn project_collection_buffers_count_in_each_snapshot() {
        let mut session = session(1);
        let mut layout = rustgis_map::layout::Layout::new("Guides", 100.0, 100.0);
        layout.guides.x = vec![1.0; 4096];
        session.project.layouts.push(layout);
        session.undo_memory.limit = 1 << 20;
        session.run("layer.visibility", &json!({"layer": "rows", "visible": false})).unwrap();
        assert!(super::step_bytes(session.undo.last().unwrap()) >= 4096 * size_of::<f64>());
    }

    #[test]
    fn workspace_image_paths_count_in_held_and_can_trim_history() {
        let mut session = session(1);
        let images: Vec<_> = (0..128).map(|i| format!("/imagery/{i}/{}.tif", "x".repeat(4096))).collect();
        let paths: usize = images.iter().map(String::len).sum();
        session.project.workspaces.push(crate::cmd::imagery::Workspace {
            name: "Ortho".into(),
            kind: "ortho".into(),
            images,
            cell_size: None,
            crs: None,
            projected_cell_size: None,
            method: "first".into(),
        });
        session.undo_memory.limit = paths + paths / 2;
        let mark = session.notice_mark();
        session.run("layer.visibility", &json!({"layer": "rows", "visible": false})).unwrap();
        let open = session.undo_memory.held(&session.project, &[], &[]);
        let held = session.undo_memory.held(&session.project, &session.undo, &[]);
        assert!(held - open >= paths as u64);
        assert!(session.notices_since(mark).is_empty());
        session.run("layer.visibility", &json!({"layer": "rows", "visible": true})).unwrap();
        assert_eq!(session.undo_depth(), 1);
        let notices = session.notices_since(mark);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].text.starts_with("Undo history is limited by memory"));
    }

    #[test]
    fn named_project_collections_charge_their_owned_members() {
        use crate::cmd::{
            imagery::Workspace,
            sharing::{DataStore, MapDataset, RemoteItem, SharedItem},
        };
        use crate::project::{Job, Model, ModelEdge, ModelGraph, ModelNode, ModelStep, StyleItem, Task, TaskStep};
        use rustgis_map::{
            Labeling, Renderer, Rgba, Symbol,
            color::{CustomRamp, Ramp},
            report::{Report, ReportChart, Section, Stat},
        };

        let len = 64 << 10;
        let text = || "x".repeat(len);
        let ramp = || {
            let mut ramp = CustomRamp::new("Ramp", Default::default(), vec![(None, Rgba([0, 0, 0, 255])); 256]).unwrap();
            *ramp.name_mut() = text();
            ramp
        };
        let mut missing = Vec::new();
        for family in
            ["folders", "ramps", "workspaces", "jobs", "reports", "shared", "removed", "stores", "tasks", "models", "styles", "graduated"]
        {
            let mut project = crate::Project::default();
            let before = super::owned_buffer_bytes(&project);
            let (copies, extra) = match family {
                "folders" => {
                    project.folders.push(text());
                    (1, 0)
                }
                "ramps" => {
                    project.ramps.push(ramp());
                    (1, 256 * size_of::<(f64, Rgba)>())
                }
                "workspaces" => {
                    project.workspaces.push(Workspace {
                        name: text(),
                        kind: text(),
                        images: vec![text()],
                        cell_size: None,
                        crs: None,
                        projected_cell_size: None,
                        method: text(),
                    });
                    (4, 0)
                }
                "jobs" => {
                    project.jobs.push(Job {
                        id: 1,
                        name: text(),
                        description: text(),
                        status: text(),
                        assigned: text(),
                        extent: None,
                        created: 0.0,
                        updated: 0.0,
                    });
                    (4, 0)
                }
                "reports" => {
                    let mut report = Report::default();
                    report.name = text();
                    report.title = text();
                    report.layer = text();
                    report.where_clause = text();
                    report.fields = vec![text()];
                    report.groups = vec![text()];
                    report.sort = Some(text());
                    report.stats = vec![Stat { field: text(), kind: Default::default() }];
                    report.picture_field = Some(text());
                    report.attachments_field = Some(text());
                    report.chart = Some(ReportChart { category: text(), value: Some(text()) });
                    report.sections = vec![
                        Section::Page { title: text(), text: text(), end: false },
                        Section::Layout { layout: text(), end: false },
                        Section::Related { report: text() },
                        Section::Subreport { relationship: text(), fields: vec![text()] },
                    ];
                    project.reports.push(report);
                    (18, 0)
                }
                "shared" | "removed" => {
                    let item = SharedItem {
                        id: 1,
                        kind: text(),
                        name: text(),
                        source: text(),
                        path: text(),
                        created: 0.0,
                        updated: 0.0,
                        bytes: 0,
                        this_session: false,
                        remote: Some(RemoteItem {
                            server: text(),
                            connection: text(),
                            dataset_key: text(),
                            dataset_id: Some(text()),
                            project: text(),
                            map: text(),
                            layer_id: None,
                            analyzed: text(),
                            datasets: {
                                let mut datasets = Vec::with_capacity(1024);
                                datasets.push(MapDataset {
                                    key: text(),
                                    id: Some(text()),
                                    layer_id: 1,
                                    reads: text(),
                                    layer: text(),
                                    sent: true,
                                    project: text(),
                                    shown: true,
                                });
                                datasets
                            },
                        }),
                    };
                    if family == "shared" {
                        project.shared.push(item);
                    } else {
                        project.removed_shared.push(item.into());
                    }
                    (16, 1024 * size_of::<MapDataset>())
                }
                "stores" => {
                    project.data_stores.push(DataStore { name: text(), path: text(), this_session: false });
                    (2, 0)
                }
                "tasks" => {
                    project.tasks.push(Task {
                        name: text(),
                        description: text(),
                        steps: vec![TaskStep { title: text(), instructions: text(), command: text(), params: json!({}) }],
                    });
                    (5, 0)
                }
                "models" => {
                    project.models.push(Model {
                        name: text(),
                        steps: vec![ModelStep { tool: text(), params: json!({}) }],
                        graph: Some(ModelGraph {
                            nodes: vec![ModelNode {
                                id: text(),
                                layer: Some(text()),
                                tool: Some(text()),
                                name: Some(text()),
                                ..Default::default()
                            }],
                            edges: vec![ModelEdge { from: text(), from_port: text(), to: text(), to_port: text() }],
                        }),
                    });
                    (10, 0)
                }
                _ => {
                    let data = Dataset::new("style", GeometryType::Point, Vec::new());
                    let mut labels = Labeling::default_for(&data);
                    let class = &mut labels.default;
                    class.name = text();
                    class.field = text();
                    class.where_ = Some(text());
                    class.font = Some(text());
                    class.wrap_char = Some(text());
                    class.by =
                        rustgis_map::label_by::LabelBy { text: Some(text()), size: Some(text()), color: Some(text()), angle: Some(text()) };
                    class.priority = Some(text());
                    class.square_to = Some(rustgis_map::symbology::SquareTo { layer: text(), within: 1.0, side: Default::default() });
                    class.guide = Some(rustgis_map::symbology::LabelGuide { layer: text(), field: Some(text()) });
                    class.callout_from = Some([text(), text()]);
                    class.abbreviations.insert(text(), text());
                    labels.classes.push(labels.default.clone());
                    let symbol = Symbol::default_for(GeometryType::Point, 0);
                    let renderer = if family == "graduated" {
                        Renderer::Graduated {
                            field: text(),
                            breaks: vec![1.0],
                            symbols: vec![symbol],
                            ramp: Ramp::Custom(Box::new(ramp())),
                            method: Default::default(),
                            min: 0.0,
                            classes: 1,
                            class_labels: [(0, text())].into(),
                            class_strokes: Default::default(),
                            class_fills: Default::default(),
                            off: Default::default(),
                        }
                    } else {
                        Renderer::Unique {
                            field: text(),
                            classes: vec![(text(), symbol)],
                            other: symbol,
                            ramp: Ramp::Custom(Box::new(ramp())),
                            class_labels: [(text(), text())].into(),
                            other_label: Some(text()),
                            class_strokes: [(text(), Vec::new())].into(),
                            other_strokes: Vec::new(),
                            class_fills: [(text(), Vec::new())].into(),
                            other_fills: Vec::new(),
                            expression: Some(text()),
                            keep_order: false,
                            off: Default::default(),
                            other_off: false,
                            heading: Some(text()),
                        }
                    };
                    project.styles.push(StyleItem {
                        name: text(),
                        geometry: GeometryType::Point,
                        renderer,
                        labels,
                        transparency: 0.0,
                        stroke_repairs: Default::default(),
                        levels_unread: Default::default(),
                    });
                    (if family == "graduated" { 36 } else { 43 }, 256 * size_of::<(f64, Rgba)>())
                }
            };
            let mut added = super::owned_buffer_bytes(&project) - before;
            if family == "removed" {
                let mut seen = std::collections::HashSet::new();
                added += super::shared_bytes(std::iter::once(&project), &mut seen) as usize;
                assert_eq!(super::shared_bytes(std::iter::once(&project.clone()), &mut seen), 0);
            }
            if added < copies * len + extra {
                missing.push((family, added, copies * len + extra));
            }
        }
        assert!(missing.is_empty(), "undercounted (family, charged, payload): {missing:?}");
    }

    /// A heading over Unique Values' classes (#2549) is charged with the renderer's other texts.
    #[test]
    fn a_unique_values_heading_is_counted() {
        let mut s = Session::new(crate::sample::world_project());
        s.run("layer.symbology", &json!({"layer": "Cities", "type": "unique", "field": "name"})).unwrap();
        let bytes = |s: &Session| super::renderer_buffers(&s.map().layer_by_name("Cities").unwrap().renderer);
        let before = bytes(&s);
        s.run("layer.symbology", &json!({"layer": "Cities", "type": "unique", "heading": "x".repeat(200)})).unwrap();
        assert!(bytes(&s) >= before + 200, "{} after {before}", bytes(&s));
    }

    #[test]
    fn retained_history_text_counts_in_each_snapshot() {
        for field in ["tool", "id", "command", "message", "output"] {
            let mut session = session(1);
            let text = "x".repeat(64 << 10);
            let len = text.len();
            let mut record = crate::GpRecord {
                tool: "Test".into(),
                id: String::new(),
                params: json!({}),
                command: None,
                at: 0,
                ok: true,
                messages: Vec::new(),
                millis: 0,
                outputs: Vec::new(),
            };
            match field {
                "tool" => record.tool = text,
                "id" => record.id = text,
                "command" => record.command = Some((text, json!({}))),
                "message" => record.messages.push(text),
                _ => record.outputs.push(text),
            }
            session.project.gp_history.push(record);
            session.undo_memory.limit = 1 << 20;
            session.run("layer.visibility", &json!({"layer": "rows", "visible": false})).unwrap();
            assert!(super::step_bytes(session.undo.last().unwrap()) >= len, "field: {field}");
        }
    }

    #[test]
    fn rolling_back_a_savepoint_refreshes_live_parameter_memory() {
        let mut session = session(1);
        session.undo_memory.memory = Some(1 << 30);
        let state = session.state();
        let result = session.savepoint("Fail", |session| {
            session.push_gp_record(crate::GpRecord {
                tool: "Test".into(),
                id: String::new(),
                params: json!({"text": "x".repeat(64 << 10)}),
                command: None,
                at: 0,
                ok: true,
                messages: Vec::new(),
                millis: 0,
                outputs: Vec::new(),
            });
            session.undo_memory.publish(&session.project, &session.undo, &session.redo, session.state);
            Err("failed".into())
        });
        assert!(result.is_err());
        assert_eq!(session.state(), state);
        assert!(session.project.gp_history.is_empty());
        session.run("map.zoomIn", &json!({})).unwrap();
        let actual = session.undo_memory.held(&session.project, &session.undo, &session.redo);
        assert_eq!(session.undo_memory.holding.bytes(), actual);
    }

    #[test]
    fn a_deep_model_parameter_string_counts_in_snapshot_bytes() {
        let mut session = session(1);
        let text = "x".repeat(64 << 10);
        let len = text.len();
        let params = (0..129).fold(json!(text), |value, _| serde_json::Value::Array(vec![value]));
        session.project.models.push(crate::project::Model {
            name: "Model".into(),
            steps: vec![crate::project::ModelStep { tool: "buffer".into(), params }],
            graph: None,
        });
        session.undo_memory.limit = 1 << 20;
        session.run("layer.visibility", &json!({"layer": "rows", "visible": false})).unwrap();
        assert!(super::step_bytes(session.undo.last().unwrap()) >= len);
    }

    #[test]
    fn live_parameter_accounting_reuses_the_walk_until_the_project_changes() {
        let mut session = session(1);
        session.undo_memory.memory = Some(1 << 30);
        session.undo_memory.limit = 1 << 20;
        session.project.gp_history.push(crate::GpRecord {
            tool: "Test".into(),
            id: String::new(),
            params: json!({"text": "x".repeat(32 << 10)}),
            command: None,
            at: 0,
            ok: true,
            messages: Vec::new(),
            millis: 0,
            outputs: Vec::new(),
        });
        session.run("map.zoomIn", &json!({})).unwrap();
        let walks = super::PARAMETER_WALKS.with(std::cell::Cell::get);
        let held = session.undo_memory.holding.bytes();
        let state = session.state();
        session.run("map.zoomOut", &json!({})).unwrap();
        assert_eq!(session.state(), state);
        assert_eq!(super::PARAMETER_WALKS.with(std::cell::Cell::get), walks);

        session.run("gp.clearHistory", &json!({})).unwrap();
        // One walk for the snapshot that still holds the parameters and one for the
        // changed live project. The former live payload is now held by just the snapshot.
        assert_eq!(super::PARAMETER_WALKS.with(std::cell::Cell::get), walks + 2);
        session.clear_history();
        session.run("map.zoomIn", &json!({})).unwrap();
        assert!(session.undo_memory.holding.bytes() < held);
    }

    #[test]
    fn deep_history_params_leave_published_memory_and_undo_sane() {
        let mut session = session(1);
        let params = (0..128).fold(json!(0), |value, _| serde_json::Value::Array(vec![value]));
        session.project.gp_history.push(crate::GpRecord {
            tool: "Test".into(),
            id: String::new(),
            params,
            command: None,
            at: 0,
            ok: true,
            messages: Vec::new(),
            millis: 0,
            outputs: Vec::new(),
        });
        session.undo_memory.memory = Some(1 << 30);
        session.undo_memory.limit = 64 << 10;
        let mark = session.notice_mark();
        for visible in [false, true, false] {
            session.run("layer.visibility", &json!({"layer": "rows", "visible": visible})).unwrap();
        }
        let reported = session.undo_memory.holding.bytes();
        assert!(reported < 1 << 20, "three small snapshots report {reported} bytes");
        let process = rustgis_data::memory::held();
        assert!((reported..=u64::MAX / 2).contains(&process), "process reports {process} bytes");
        assert_eq!(session.undo_depth(), 3);
        assert!(session.notices_since(mark).is_empty());
    }

    fn embedded_picture_layout() -> (rustgis_map::layout::Layout, usize) {
        use base64::Engine;
        use rustgis_map::layout::{ElementKind, Layout};

        let mut png = Vec::new();
        let mut noise = 1_u32;
        rustgis_data::png::write_rgba(&mut png, 128, 128, |line| {
            for pixel in line.as_chunks_mut::<4>().0 {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *pixel = noise.to_le_bytes();
            }
        })
        .unwrap();
        let image = base64::engine::general_purpose::STANDARD.encode(png);
        let picture_bytes = image.len();
        assert!(picture_bytes > 32 << 10);
        let mut layout = Layout::new("Picture", 100.0, 100.0);
        layout.add("Embedded", (0.0, 0.0, 50.0, 50.0), ElementKind::picture(image, None));
        (layout, picture_bytes)
    }

    #[test]
    fn an_embedded_layout_picture_counts_in_held_and_can_trim_history() {
        let mut session = session(1);
        let (layout, picture_bytes) = embedded_picture_layout();
        session.project.layouts.push(layout);
        session.undo_memory.limit = picture_bytes + picture_bytes / 2;

        let mark = session.notice_mark();
        session.run("layer.visibility", &json!({"layer": "rows", "visible": false})).unwrap();
        assert!(session.notices_since(mark).is_empty());
        let open = session.undo_memory.held(&session.project, &[], &[]);
        let held = session.undo_memory.held(&session.project, &session.undo, &[]);
        assert!(held - open >= picture_bytes as u64);
        session.run("layer.visibility", &json!({"layer": "rows", "visible": true})).unwrap();
        assert_eq!(session.undo_depth(), 1);
        let notices = session.notices_since(mark);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].text.starts_with("Undo history is limited by memory"));
    }

    /// A north arrow's SVG (#4308) is held as a picture's image is.
    #[test]
    fn a_north_arrow_svg_counts_in_held() {
        use rustgis_map::layout::{ElementKind, Layout};
        let mut session = session(1);
        let mut layout = Layout::new("Arrow", 100.0, 100.0);
        layout.add("North", (0.0, 0.0, 10.0, 10.0), ElementKind::north_arrow(0));
        session.project.layouts.push(layout);
        let without = session.undo_memory.held(&session.project, &[], &[]);
        let svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\"><!--{}--></svg>", "x".repeat(256 << 10));
        if let ElementKind::NorthArrow { svg: held, .. } = &mut session.project.layouts[0].elements[0].kind {
            *held = Some(svg.as_str().into());
        }
        let with = session.undo_memory.held(&session.project, &[], &[]);
        assert!(with - without >= svg.len() as u64, "{without} {with}");
    }

    /// Undo steps hold the one text a north arrow's SVG is: it is counted once, not for each step.
    #[test]
    fn a_north_arrow_svg_shared_with_the_undo_steps_is_counted_once() {
        let mut session = session(1);
        session.run("layout.new", &json!({"name": "Poster", "template": "map"})).unwrap();
        let svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\"><!--{}--></svg>", "x".repeat(200 << 10));
        let id = session.run("layout.addElement", &json!({"kind": "northArrow", "svg": svg})).unwrap()["element"].as_u64().unwrap();
        let open = session.undo_memory.held(&session.project, &[], &[]);
        for x in [10, 20, 30, 40] {
            session.run("layout.update", &json!({"element": id, "x": x})).unwrap();
        }
        let total = session.undo_memory.held(&session.project, &session.undo, &session.redo);
        assert!(total.saturating_sub(open) < svg.len() as u64, "the text held once: {open} then {total}");
    }

    /// Each Exclude makes the layer a new exclusions table, which Undo keeps: each distinct table
    /// is counted once, and the copies that share one cost nothing more.
    #[test]
    fn exclusions_held_by_undo_steps_count_once_a_table() {
        let mut session = session(1);
        // Room for every step, so none is dropped.
        session.undo_memory.limit = 1 << 30;
        let fingerprints: Vec<String> = (1..=4000u128).map(|n| format!("{n:032x}")).collect();
        let exclude = |session: &mut Session, from: usize, reason: &str| {
            let p = json!({"layer": "rows", "kind": "geometry-invalid", "scope": "feature", "fingerprints": fingerprints[from..from + 2000], "reason": reason});
            session.run("attention.exclude", &p).unwrap();
        };
        let open = session.undo_memory.held(&session.project, &[], &[]);
        exclude(&mut session, 0, "drawn this way on purpose");
        let one = session.map().layers[0].exclusions.held_bytes() as u64;
        assert!(one >= 48_000, "{one}");
        let held = session.undo_memory.held(&session.project, &session.undo, &session.redo);
        assert!(held - open >= one, "the live table: {open} then {held}");
        exclude(&mut session, 2000, "checked on site");
        let two = session.map().layers[0].exclusions.held_bytes() as u64;
        let held = session.undo_memory.held(&session.project, &session.undo, &session.redo);
        // The live table and the first one the Undo step keeps; the step before it held none.
        assert!(held - open >= one + two, "both tables: {open} then {held}");
        // Steps that leave the table as it was share it: a visibility change adds no copy.
        for visible in [false, true, false] {
            session.run("layer.visibility", &json!({"layer": "rows", "visible": visible})).unwrap();
        }
        let after = session.undo_memory.held(&session.project, &session.undo, &session.redo);
        assert!(after.saturating_sub(held) < one, "shared tables counted once: {held} then {after}");
    }

    #[test]
    fn undo_restores_a_layout_picture_to_published_live_memory() {
        let mut session = session(1);
        let (layout, picture_bytes) = embedded_picture_layout();
        session.project.layouts.push(layout);
        session.undo_memory.limit = 1 << 20;
        session.undo_memory.memory = Some(1 << 30);

        session.run("layout.remove", &json!({"name": "Picture"})).unwrap();
        assert!(session.project.layouts.is_empty());
        let without_picture = session.undo_memory.holding.bytes();
        session.run("edit.undo", &json!({})).unwrap();

        assert_eq!(session.project.layouts.len(), 1);
        let live = session.undo_memory.held(&session.project, &[], &[]);
        let published = session.undo_memory.holding.bytes();
        assert!(published >= without_picture, "live still holds the same bytes as the prior snapshot");
        assert!(live >= picture_bytes as u64, "the live project holds the restored picture");
    }

    #[test]
    fn held_and_trim_agree_on_the_cost_of_history_with_shared_rows() {
        let mut session = session(1);
        for visible in [false, true] {
            session.run("layer.visibility", &json!({"layer": "rows", "visible": visible})).unwrap();
        }
        session.run("edit.undo", &json!({})).unwrap();
        let open = session.undo_memory.held(&session.project, &[], &[]);
        let total = session.undo_memory.held(&session.project, &session.undo, &session.redo);
        let history = usize::try_from(total - open).unwrap();
        assert!(history > 2 * STEP_BYTES, "both records and their key buffers are held");
        session.undo_memory.limit = history;
        session.trim_undo_memory();
        assert_eq!((session.undo_depth(), session.can_redo()), (1, true));
        session.undo_memory.limit -= 1;
        session.trim_undo_memory();
        assert_eq!((session.undo_depth(), session.can_redo()), (1, false));
        assert!(session.notices.last().unwrap().text.contains("older steps are dropped"));
    }

    #[test]
    fn steps_with_shared_rows_still_count_against_the_budget() {
        let mut session = session(1);
        session.undo_memory.limit = 2 * snapshot_overhead(&session);
        let mark = session.notice_mark();
        for visible in [false, true, false, true, false] {
            session.run("layer.visibility", &json!({"layer": "rows", "visible": visible})).unwrap();
        }
        assert_eq!(session.undo_depth(), 2);
        let notices = session.notices_since(mark);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].text.contains("older steps are dropped"), "{notices:?}");
    }

    #[test]
    fn shared_snapshots_are_counted_once_and_dropping_is_said_once() {
        let mut session = session(1024);
        let overhead = snapshot_overhead(&session);
        session.undo_memory.limit = (2 << 10) + 3 * overhead;
        let mark = session.notice_mark();
        for visible in [false, true] {
            session.run("layer.visibility", &json!({"layer": "rows", "visible": visible})).unwrap();
        }
        let b = "b".repeat(1024 + 2 * overhead);
        let c = "c".repeat(b.len());
        edit(&mut session, &b);
        assert_eq!(session.undo_depth(), 3);
        assert!(session.notices_since(mark).is_empty());

        // Both visibility steps and the first edit own the same initial rows. All three have
        // to go before the second edit fits, while the remaining step spans b to c.
        edit(&mut session, &c);
        let notices = session.notices_since(mark);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].text.contains("older steps are dropped"), "{notices:?}");
        assert_eq!(session.undo_depth(), 1);

        let mark = session.notice_mark();
        session.run("edit.undo", &json!({})).unwrap();
        assert_eq!(value(&session), &Value::Text(b.clone()));
        session.run("edit.redo", &json!({})).unwrap();
        assert_eq!(value(&session), &Value::Text(c.clone()));
        assert!(session.notices_since(mark).is_empty());

        // Past the budget each edit drops a step again, without saying it again.
        let mark = session.notice_mark();
        edit(&mut session, &b);
        assert_eq!(session.undo_depth(), 1);
        assert!(session.notices_since(mark).is_empty());

        // Another project's first drop is said again.
        session.clear_history();
        edit(&mut session, &c);
        let mark = session.notice_mark();
        edit(&mut session, &b);
        assert_eq!(session.notices_since(mark).len(), 1);
    }

    #[test]
    fn keeps_the_newest_undo_even_when_its_rows_exceed_the_budget() {
        let mut session = session(4096);
        edit(&mut session, "small");
        assert_eq!(session.undo_depth(), 1);
        assert!(session.notices.is_empty());
        edit(&mut session, "smaller");
        assert_eq!(session.undo_depth(), 1);
        assert_eq!(session.notices.len(), 1);
        assert!(session.notices[0].text.contains("older steps are dropped"));
        session.run("edit.undo", &json!({})).unwrap();
        assert_eq!(value(&session), &Value::Text("small".into()));
    }

    #[test]
    fn cuts_the_farthest_redo_when_undo_moves_large_live_rows_into_history() {
        let mut session = session(1);
        let b = "b".repeat(1200);
        let c = "c".repeat(1200);
        edit(&mut session, &b);
        edit(&mut session, &c);
        let mark = session.notice_mark();
        session.run("edit.undo", &json!({})).unwrap();
        assert_eq!(value(&session), &Value::Text(b.clone()));
        session.run("edit.undo", &json!({})).unwrap();
        assert_eq!(value(&session), &Value::Text("a".into()));
        let notices = session.notices_since(mark);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].text.contains("older steps are dropped"));
        session.run("edit.redo", &json!({})).unwrap();
        assert_eq!(value(&session), &Value::Text(b));
        assert!(!session.can_redo(), "only the nearer redo fits");
    }

    /// A project with one 64 × 64 raster (16 KiB of pixels) and no rows.
    fn raster_session(limit: usize) -> Session {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut session = Session::new(crate::Project::default());
        let gt = GeoTransform { origin_x: 0.0, origin_y: 64.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("grid", 64, 64, vec![vec![1.0; 64 * 64]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        session.map_mut().add_raster("grid", rustgis_map::raster::RasterLayer::from_path(r, "grid.tif"));
        session.undo_memory.limit = limit;
        session.undo_memory.free = || None;
        session
    }

    fn paint(session: &mut Session, value: f64) {
        let square = json!([[1.0, 1.0], [10.0, 1.0], [10.0, 10.0], [1.0, 10.0]]);
        session.run("raster.editPixels", &json!({"layer": "grid", "polygon": square, "value": value})).unwrap();
    }

    #[test]
    fn raster_edits_count_their_pixels_against_the_undo_budget() {
        // Each step keeps 16 KiB of pixels. Leave room for two copies above the step overhead (#2908).
        let mut session = raster_session(1 << 30);
        let mark = session.notice_mark();
        paint(&mut session, 2.0);
        session.undo_memory.limit = (40 << 10) + 2 * super::step_bytes(session.undo.last().unwrap());
        for value in 3..7 {
            paint(&mut session, f64::from(value));
        }
        assert_eq!(session.undo_depth(), 2);
        let notices = session.notices_since(mark);
        assert_eq!(notices.iter().filter(|n| n.text.contains("older steps are dropped")).count(), 1, "{notices:?}");

        // With room for them all, every step is kept and nothing is said.
        let mut session = raster_session(1 << 30);
        let mark = session.notice_mark();
        for value in 2..7 {
            paint(&mut session, f64::from(value));
        }
        assert_eq!(session.undo_depth(), 5);
        assert!(!session.notices_since(mark).iter().any(|n| n.text.contains("older steps are dropped")));
    }

    /// #5876: a moved scan shares its cells with the step Undo keeps, so the step costs the budget no pixels.
    #[test]
    fn a_moved_scan_costs_the_undo_budget_no_pixels() {
        let mut session = raster_session(1 << 30);
        let id = session.map().layer_by_name("grid").unwrap().id;
        let layer = session.map_mut().layer_mut(id).and_then(|l| l.raster.as_mut()).unwrap();
        layer.placement = Some([0.0, 0.0, 4.0, 4.0]);
        let mut scan = layer.preview_ok("test fixture").unwrap().as_ref().clone();
        scan.georeferenced = false;
        layer.data = Some(rustgis_data::raster::LayerPixels::new(std::sync::Arc::new(scan)));
        let moved = |session: &mut Session, east: f64| {
            session.run("raster.moveScan", &json!({"layer": "grid", "extent": [0.0, 0.0, east, 4.0]})).unwrap();
        };
        moved(&mut session, 5.0);
        // Less than one copy of the 16 KiB of pixels above the steps' own records: four moves fit only if none is charged.
        session.undo_memory.limit = (8 << 10) + 4 * super::step_bytes(session.undo.last().unwrap());
        for east in 6..9 {
            moved(&mut session, f64::from(east));
        }
        assert_eq!(session.undo_depth(), 4, "every move kept: the cells are held once");
    }

    /// Memory planned so the open rows and one copy of them fit with `spare` bytes over,
    /// without the history.
    fn room_for_one_copy(session: &mut Session, spare: u64) -> u64 {
        let rows = session.map().layer_by_name("rows").unwrap().dataset.features.clone();
        let copy = session.undo_memory.rows_bytes(&rows);
        let open = session.undo_memory.held(&session.project, &[], &[]);
        let target = open + copy + spare;
        // `usable` leaves a quarter: the smallest memory whose three quarters reach the target.
        let memory = (target * 4).div_ceil(3) + 4;
        assert!(rustgis_data::memory::usable(Some(memory)).unwrap() >= target);
        memory
    }

    #[test]
    fn column_schema_edits_fit_without_room_for_a_row_copy() {
        use crate::cmd::reads::read_ahead;
        fn features(s: &Session, table: bool) -> &Features {
            if table { &s.project.tables[0].dataset.features } else { &s.map().layers[0].dataset.features }
        }
        let edit_budget = 8 << 10;
        for table in [false, true] {
            for background in [false, true] {
                let mut s = session(64 << 10);
                let mut target = if table {
                    let layer = s.map_mut().layers.pop().unwrap();
                    json!({"table": s.project.add_table(layer.dataset)})
                } else {
                    json!({"layer": "rows"})
                };
                let before = features(&s, table).clone();
                let held = s.undo_memory.held(&s.project, &[], &[]);
                let total_budget = held + edit_budget;
                // Only three quarters of the memory limit are available for the project and edit.
                let memory = (total_budget * 4).div_ceil(3);
                let available = rustgis_data::memory::usable(Some(memory)).unwrap() - held;
                assert!(available < s.undo_memory.rows_bytes(&before));
                s.undo_memory.memory = Some(memory);
                s.undo_memory.limit = 1 << 30;
                target["name"] = json!("added");
                if background {
                    let ahead = read_ahead(&mut s, "edit.addField", &target).unwrap().refresh_table_input(&mut s).unwrap();
                    let read = ahead.run(&rustgis_analysis::control::Control::stoppable()).unwrap();
                    s.finish_read(read).unwrap();
                } else {
                    s.run("edit.addField", &target).unwrap();
                }
                let added = features(&s, table);
                assert_eq!(added.width(), 2);
                assert_eq!(added.value(0, 1), &Value::Null);
                assert!(std::ptr::eq(added.value(0, 0).as_str().unwrap(), before.value(0, 0).as_str().unwrap()));
                s.run("edit.undo", &json!({})).unwrap();
                assert!(features(&s, table).shares(&before));
                s.run("edit.redo", &json!({})).unwrap();
                target["field"] = json!("added");
                s.run("edit.deleteField", &target).unwrap();
                assert_eq!(features(&s, table).width(), 1);
                assert!(std::ptr::eq(features(&s, table).value(0, 0).as_str().unwrap(), before.value(0, 0).as_str().unwrap()));
                s.run("edit.undo", &json!({})).unwrap();
                assert_eq!(features(&s, table).width(), 2);
            }
        }
    }

    #[test]
    fn source_column_schema_edits_reserve_room_for_reconciliation() {
        use crate::cmd::reads::read_ahead;
        use rustgis_map::source::{PostgisEdit, PostgisOrigin, RowVersion};

        for add in [false, true] {
            let mut s = session(64 << 10);
            let layer = &mut s.map_mut().layers[0];
            let versions = layer.dataset.features.rows().map(|r| (r.id(), RowVersion { version: 1, hash: 0 })).collect();
            layer.postgis = Some(PostgisEdit {
                origin: PostgisOrigin {
                    database: "postgres:host=127.0.0.1 dbname=gis".into(),
                    table: "rows".into(),
                    family: None,
                    crs: None,
                },
                key: "fid".into(),
                srid: 4326,
                writable: true,
                condition: None,
                limit: 0,
                versions,
            });
            let before = layer.dataset.features.clone();
            let held = s.undo_memory.held(&s.project, &[], &[]);
            let column_only = before.column_edit_bytes(add) as u64;
            let memory = |edit_budget: u64| ((held + edit_budget) * 4).div_ceil(3);
            let (command, p) = if add {
                ("edit.addField", json!({"layer": "rows", "name": "added"}))
            } else {
                ("edit.deleteField", json!({"layer": "rows", "field": "text"}))
            };
            // This budget admits the field allocation alone. Reconciliation must still fit.
            s.undo_memory.memory = Some(memory(column_only));
            let err = s.run(command, &p).unwrap_err();
            assert!(err.contains("source row keys"), "{err}");
            assert!(s.map().layers[0].dataset.features.shares(&before));
            if add {
                let ahead = read_ahead(&mut s, command, &p).unwrap();
                let err = ahead.refresh_table_input(&mut s).err().unwrap();
                assert!(err.contains("source row keys"), "{err}");
            }

            let full_budget = column_only + crate::source_id_set_bytes(before.len()) as u64;
            assert!(full_budget < s.undo_memory.rows_bytes(&before));
            s.undo_memory.memory = Some(memory(full_budget));
            if add {
                let ahead = read_ahead(&mut s, command, &p).unwrap().refresh_table_input(&mut s).unwrap();
                let read = ahead.run(&rustgis_analysis::control::Control::stoppable()).unwrap();
                s.finish_read(read).unwrap();
            } else {
                s.run(command, &p).unwrap();
            }
            let after = &s.map().layers[0].dataset.features;
            assert_eq!(after.width(), if add { 2 } else { 0 });
            assert_eq!(after.rows().next().unwrap().id(), before.rows().next().unwrap().id());
        }
    }

    #[test]
    fn calculate_field_fits_without_room_for_a_row_copy() {
        let mut s = session(64 << 10);
        let layer = &mut s.map_mut().layers[0];
        let field = layer.dataset.ensure_field("score", FieldType::Double);
        let before = layer.dataset.features.clone();
        let held = s.undo_memory.held(&s.project, &[], &[]);
        let usable = held + (16 << 10);
        assert!(held + s.undo_memory.rows_bytes(&before) > usable);
        s.undo_memory.memory = Some((usable * 4).div_ceil(3));
        s.undo_memory.limit = 1 << 30;
        let params = json!({"layer": "rows", "field": "score", "expression": "5 / 2.0"});
        s.run("edit.calculateField", &params).unwrap();

        let features = &s.map().layers[0].dataset.features;
        assert_eq!(features.value(0, field), &Value::Float(2.5));
        assert!(std::ptr::eq(features.value(0, 0).as_str().unwrap(), before.value(0, 0).as_str().unwrap()));
        s.run("edit.undo", &json!({})).unwrap();
        assert!(s.map().layers[0].dataset.features.shares(&before));
        s.run("edit.redo", &json!({})).unwrap();
        assert_eq!(s.map().layers[0].dataset.features.value(0, field), &Value::Float(2.5));
    }

    #[test]
    fn calculate_field_limits_the_columns_scanned_for_reduced_admission() {
        let mut s = session(64 << 10);
        let layer = &mut s.map_mut().layers[0];
        let score = layer.dataset.ensure_field("score", FieldType::Double);
        for n in 1..=5 {
            let field = layer.dataset.ensure_field(&format!("n{n}"), FieldType::Integer);
            layer.dataset.features.set_value(0, field, Value::Int(n));
        }
        let before = layer.dataset.features.clone();
        let held = s.undo_memory.held(&s.project, &[], &[]);
        let usable = held + (16 << 10);
        assert!(held + s.undo_memory.rows_bytes(&before) > usable);
        s.undo_memory.memory = Some((usable * 4).div_ceil(3));
        s.undo_memory.limit = 1 << 30;
        let params = |expression| json!({"layer": "rows", "field": "score", "expression": expression});
        let err = s.run("edit.calculateField", &params("n1 + n2 + n3 + n4 + n5")).unwrap_err();
        assert!(err.contains("the edit copies its rows"), "{err}");
        assert!(s.map().layers[0].dataset.features.shares(&before));
        s.run("edit.calculateField", &params("n1 + n2 + n3 + n4 + n1")).unwrap();
        assert_eq!(s.map().layers[0].dataset.features.value(0, score), &Value::Float(11.0));
    }

    #[test]
    fn calculate_field_admits_the_selection_at_read_landing() {
        use crate::cmd::reads::{read_ahead, read_land};
        use rustgis_analysis::control::Control;

        let mut s = session(64 << 10);
        let layer = &mut s.map_mut().layers[0];
        let field = layer.dataset.ensure_field("score", FieldType::Double);
        // Text of its own in each row, so the full part these rows make can't keep it as a
        // dictionary: the rows hold more than the budget leaves however they are kept.
        for i in 1..4096 {
            layer.dataset.push(None, vec![Value::Text(format!("{i:x>128}")), Value::Null]);
        }
        layer.selection = vec![0];
        let before = layer.dataset.features.clone();
        let held = s.undo_memory.held(&s.project, &s.undo, &s.redo);
        let usable = held + (256 << 10);
        assert!(held + s.undo_memory.rows_bytes(&before) > usable);
        s.undo_memory.memory = Some((usable * 4).div_ceil(3));
        s.undo_memory.limit = 1 << 30;
        let p = json!({"layer": "rows", "field": "score", "expression": "2.5"});
        for expand_selection in [true, false] {
            let ahead = read_ahead(&mut s, "edit.calculateField", &p).unwrap().refresh_table_input(&mut s).unwrap();
            assert!(!ahead.reads());
            let read = ahead.run(&Control::stoppable()).unwrap();
            if expand_selection {
                // An empty selection processes every row. That no longer fits this budget.
                s.map_mut().layers[0].selection.clear();
                let err = read_land(&mut s, read).unwrap_err();
                assert!(err.contains("the edit copies its rows"), "{err}");
                assert_eq!(s.undo_depth(), 0);
                assert!(s.map().layers[0].dataset.features.shares(&before));
                s.map_mut().layers[0].selection = vec![0];
            } else {
                read_land(&mut s, read).unwrap();
                let features = &s.map().layers[0].dataset.features;
                assert_eq!(features.value(0, field), &Value::Float(2.5));
                assert_eq!(features.value(1, field), &Value::Null);
            }
        }
    }

    #[test]
    fn calculate_field_table_checks_the_full_copy_only_before_work() {
        use crate::cmd::reads::{read_ahead, read_land};
        use rustgis_analysis::control::Control;

        let mut s = session(64 << 10);
        let mut dataset = s.map_mut().layers.pop().unwrap().dataset;
        let field = dataset.ensure_field("score", FieldType::Double);
        let before = dataset.features.clone();
        let table = s.project.add_table(dataset);
        let held = s.undo_memory.held(&s.project, &[], &[]);
        let full_copy = s.undo_memory.rows_bytes(&before);
        let tight = ((held + (16 << 10)) * 4).div_ceil(3);
        assert!(rustgis_data::memory::usable(Some(tight)).unwrap() < held + full_copy);
        s.undo_memory.memory = Some(tight);
        s.undo_memory.limit = 1 << 30;
        let p = json!({"table": table, "field": "score", "expression": "2.5"});
        let err = read_ahead(&mut s, "edit.calculateField", &p).unwrap().refresh_table_input(&mut s).err().unwrap();
        assert!(err.contains("the edit copies its rows"), "{err}");

        s.undo_memory.memory = Some(((held + full_copy) * 4).div_ceil(3));
        let ahead = read_ahead(&mut s, "edit.calculateField", &p).unwrap().refresh_table_input(&mut s).unwrap();
        assert!(ahead.reads());
        let read = ahead.run(&Control::stoppable()).unwrap();
        // The worker's result is ready. Landing must not try to admit another full edit.
        s.undo_memory.memory = Some(tight);
        read_land(&mut s, read).unwrap();
        let features = &s.project.table(table).unwrap().dataset.features;
        assert_eq!(features.value(0, field), &Value::Float(2.5));
        assert_eq!(s.undo_depth(), 1);
        assert_eq!(s.undo_memory.in_flight.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    #[test]
    fn calculate_field_preserves_undo_history_with_the_smaller_allowance() {
        let mut s = session(64 << 10);
        let field = s.map_mut().layers[0].dataset.ensure_field("score", FieldType::Double);
        s.undo_memory.limit = 1 << 30;
        s.run("edit.setValue", &json!({"layer": "rows", "row": 0, "field": "score", "value": 4.0})).unwrap();
        let held = s.undo_memory.held(&s.project, &s.undo, &s.redo);
        s.undo_memory.memory = Some(((held + (16 << 10)) * 4).div_ceil(3) + 4);
        s.run("edit.calculateField", &json!({"layer": "rows", "field": "score", "expression": "score + 2"})).unwrap();
        assert_eq!(s.undo_depth(), 2);
        assert_eq!(s.map().layers[0].dataset.features.value(0, field), &Value::Float(6.0));
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(s.map().layers[0].dataset.features.value(0, field), &Value::Float(4.0));
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(s.map().layers[0].dataset.features.value(0, field), &Value::Null);
    }

    #[test]
    fn calculate_field_text_keeps_the_full_copy_history_release() {
        let mut s = session(64 << 10);
        s.undo_memory.limit = 1 << 30;
        s.undo_memory.memory = None;
        for c in 'b'..='m' {
            edit(&mut s, &c.to_string().repeat(64 << 10));
        }
        assert_eq!(s.undo_depth(), 12);
        let rows = s.map().layers[0].dataset.features.clone();
        let open = s.undo_memory.held(&s.project, &[], &[]);
        let held = s.undo_memory.held(&s.project, &s.undo, &s.redo);
        let copy = s.undo_memory.rows_bytes(&rows);
        // The full copy fits after releasing history, while any write needs to free history.
        assert!(open + copy <= held && copy > 0);
        s.undo_memory.memory = Some((held * 4).div_ceil(3));
        let mark = s.notice_mark();
        let p = json!({"layer": "rows", "field": "text", "expression": "'updated'"});
        s.run("edit.calculateField", &p).unwrap();

        assert_eq!(value(&s), &Value::Text("updated".into()));
        assert!(s.undo_depth() < 13);
        assert!(s.notices_since(mark).iter().any(|n| n.text.contains("dropped to make room for edits")));
        s.run("edit.undo", &json!({})).unwrap();
        assert!(s.map().layers[0].dataset.features.shares(&rows));
    }

    #[test]
    fn calculate_field_numeric_falls_back_to_the_full_copy_history_release() {
        let mut s = session(64 << 10);
        let field = s.map_mut().layers[0].dataset.ensure_field("score", FieldType::Double);
        s.undo_memory.limit = 1 << 30;
        s.undo_memory.memory = None;
        for c in 'b'..='m' {
            edit(&mut s, &c.to_string().repeat(64 << 10));
        }
        assert_eq!(s.undo_depth(), 12);

        let open = s.undo_memory.held(&s.project, &[], &[]);
        let held = s.undo_memory.held(&s.project, &s.undo, &s.redo);
        let rows = s.map().layers[0].dataset.features.clone();
        assert!(open + s.undo_memory.rows_bytes(&rows) < held);
        // No edit fits beside the history as it stands, but main's copy fits after release.
        s.undo_memory.memory = Some((held * 4).div_ceil(3));
        let mark = s.notice_mark();
        let p = json!({"layer": "rows", "field": "score", "expression": "2.5"});
        s.run("edit.calculateField", &p).unwrap();

        assert_eq!(s.map().layers[0].dataset.features.value(0, field), &Value::Float(2.5));
        assert!(s.undo_depth() < 13);
        assert!(s.notices_since(mark).iter().any(|n| n.text.contains("dropped to make room for edits")));
        s.run("edit.undo", &json!({})).unwrap();
        assert!(s.map().layers[0].dataset.features.shares(&rows));
        assert_eq!(s.map().layers[0].dataset.features.value(0, field), &Value::Null);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn calculate_field_cancelled_during_evaluation_preserves_undo_and_redo() {
        use crate::cmd::reads::read_ahead;
        use rustgis_analysis::control::Control;

        let mut s = Session::new(crate::Project::default());
        s.undo_memory.memory = None;
        s.undo_memory.limit = 1 << 30;
        let text = format!("n,t\n1,{}\n2,b\n3,c\n4,d\n", "a".repeat(64 << 10));
        s.run("layer.addDataText", &json!({"fileName": "calc.csv", "text": text})).unwrap();
        let set = |n| json!({"table": "calc", "row": 0, "field": "n", "value": n});
        s.run("edit.setValue", &set(10)).unwrap();
        s.run("edit.setValue", &set(20)).unwrap();
        s.run("edit.undo", &json!({})).unwrap();
        let before = s.project.tables[0].dataset.features.clone();
        let depth = s.undo_depth();
        let redo_depth = s.redo.len();
        assert_eq!((depth, redo_depth), (2, 1));

        let held = s.undo_memory.held(&s.project, &s.undo, &s.redo);
        let usable = held + s.undo_memory.rows_bytes(&before);
        s.undo_memory.memory = Some((usable * 4).div_ceil(3));
        let p = json!({"table": "calc", "field": "n", "expression": "n + 1"});
        let ahead = read_ahead(&mut s, "edit.calculateField", &p).unwrap().refresh_table_input(&mut s).unwrap();
        // The first look is the worker's startup check. Cancel before evaluating the third row.
        let control = Control::cancelled_at_look(4);
        assert!(ahead.run(&control).is_err());
        assert_eq!(control.looked(), 4);
        s.reclaim_rooms();
        assert_eq!(s.undo_depth(), depth);
        assert_eq!(s.redo.len(), redo_depth);
        assert!(s.project.tables[0].dataset.features.shares(&before));
        assert_eq!(s.undo_memory.in_flight.load(std::sync::atomic::Ordering::Relaxed), 0);
        s.run("edit.redo", &json!({})).unwrap();
        assert_eq!(s.project.tables[0].dataset.value(0, 0), &Value::Int(20));
    }

    #[test]
    fn calculate_field_accounts_for_nested_full_turn_ring_scratch() {
        use rustgis_data::Geometry;
        use rustgis_geom::Coord;

        for (longitude, rings_half_len) in [(180.0, 2048), (10.0, 1024)] {
            let mut s = session(1 << 20);
            let layer = &mut s.map_mut().layers[0];
            layer.dataset.geometry_type = GeometryType::Polygon;
            let field = layer.dataset.ensure_field("score", FieldType::Double);
            let latitudes = (0..rings_half_len).map(|i| -90.0 + 180.0 * f64::from(i) / f64::from(rings_half_len - 1));
            let ring =
                latitudes.clone().map(|y| Coord::new(-longitude, y)).chain(latitudes.rev().map(|y| Coord::new(longitude, y))).collect();
            layer.dataset.features.set_geometry(0, Some(Geometry::Polygon(vec![vec![ring]])), &mut rustgis_data::ZmDrops::default());
            let held = s.undo_memory.held(&s.project, &[], &[]);
            // 230 KiB fits the previous three-times-chunk allowance (~192 KiB), but not
            // the 288 KiB of simultaneously live buffers the full-turn ring can allocate.
            s.undo_memory.memory = Some(((held + (230 << 10)) * 4).div_ceil(3) + 4);
            let p = json!({"layer": "rows", "field": "score", "expression": "$perimeter"});
            if longitude == 180.0 {
                let err = s.run("edit.calculateField", &p).unwrap_err();
                assert!(err.contains("the edit copies its rows"), "{err}");
                assert_eq!(s.map().layers[0].dataset.features.value(0, field), &Value::Null);
                assert_eq!(s.undo_depth(), 0);
            } else {
                let control = rustgis_analysis::control::Control::cancelled_at_look(1);
                let err = rustgis_analysis::run_under("Calculate Field", &control, || {
                    let layer = s.map().layers[0].id;
                    s.room_for_edit("edit.calculateField", true, "Calculate Field", Some(layer), None, &p).map(|_| ())
                })
                .unwrap_err();
                assert!(err.contains("was cancelled"), "{err}");
                assert_eq!(s.undo_depth(), 0);
                s.run("edit.calculateField", &p).unwrap();
                assert!(s.map().layers[0].dataset.features.value(0, field).as_f64().unwrap() > 0.0);
            }
        }
    }

    #[test]
    fn calculate_field_keeps_the_row_budget_for_unbounded_evaluation_or_subtypes() {
        use rustgis_map::design::Subtypes;

        for expression in ["length(left(text, 1))", "text + 1", "1"] {
            let mut s = session(64 << 10);
            let layer = &mut s.map_mut().layers[0];
            let field = layer.dataset.ensure_field("score", FieldType::Integer);
            if expression == "text + 1" {
                // Older data can hold text in a field whose schema says it is numeric.
                layer.dataset.fields[0].ty = FieldType::Integer;
            }
            if expression == "1" {
                layer.design.subtypes = Some(Subtypes { field: "score".into(), subtypes: Vec::new() });
            }
            let before = layer.dataset.features.clone();
            let held = s.undo_memory.held(&s.project, &[], &[]);
            s.undo_memory.memory = Some(((held + (16 << 10)) * 4).div_ceil(3) + 4);
            let p = json!({"layer": "rows", "field": "score", "expression": expression});
            let err = s.run("edit.calculateField", &p).unwrap_err();
            assert!(err.contains("not enough memory"), "{expression}: {err}");
            let after = &s.map().layers[0].dataset.features;
            assert!(after.shares(&before));
            assert_eq!(after.value(0, field), &Value::Null);
            assert_eq!(s.undo_depth(), 0);
        }
    }

    #[test]
    fn a_field_alias_does_not_reserve_a_row_copy() {
        for table in [false, true] {
            let mut s = session(4096);
            let rows = s.map().layer_by_name("rows").unwrap().dataset.features.clone();
            let mut target = if table {
                let data = s.map().layer_by_name("rows").unwrap().dataset.clone();
                json!({"table": s.project.add_table(data)})
            } else {
                json!({"layer": "rows"})
            };
            let held = s.undo_memory.held(&s.project, &[], &[]);
            s.undo_memory.memory = Some(((held + 64) * 4).div_ceil(3) + 4);
            s.undo_memory.limit = 1 << 30;
            target["field"] = json!("text");
            target["alias"] = json!("Caption");
            s.run("edit.fieldAlias", &target).expect("field-only rename must not reserve rows");
            let data = if table { &s.project.tables[0].dataset } else { &s.map().layer_by_name("rows").unwrap().dataset };
            assert_eq!(data.fields[0].alias.as_deref(), Some("Caption"));
            assert!(data.features.shares(&rows));
            assert_eq!(s.undo_depth(), 1);
            s.run("edit.undo", &json!({})).unwrap();
            let data = if table { &s.project.tables[0].dataset } else { &s.map().layer_by_name("rows").unwrap().dataset };
            assert_eq!(data.fields[0].alias, None);
            assert!(data.features.shares(&rows));
        }
    }

    #[test]
    fn an_edit_that_fits_beside_the_history_drops_nothing() {
        let mut session = session(4096);
        session.undo_memory.limit = 1 << 30;
        session.undo_memory.memory = Some(1 << 40);
        let mark = session.notice_mark();
        edit(&mut session, "b");
        edit(&mut session, "c");
        assert_eq!(session.undo_depth(), 2);
        assert!(session.notices_since(mark).is_empty());
    }

    #[test]
    fn older_steps_make_room_for_an_edit_and_that_is_said_once() {
        let mut session = session(4096);
        session.undo_memory.limit = 1 << 30;
        session.undo_memory.memory = None;
        let (b, c) = ("b".repeat(4096), "c".repeat(4096));
        edit(&mut session, &b);
        edit(&mut session, &c);
        assert_eq!(session.undo_depth(), 2);
        let memory = room_for_one_copy(&mut session, 64);
        session.undo_memory.memory = Some(memory);
        let mark = session.notice_mark();
        edit(&mut session, "d");
        let notices = session.notices_since(mark);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].text.contains("dropped to make room for edits (2 before editing rows)"), "{notices:?}");
        assert_eq!(value(&session), &Value::Text("d".into()));
        // The step the edit made undoes it.
        session.run("edit.undo", &json!({})).unwrap();
        assert_eq!(value(&session), &Value::Text(c.clone()));
        session.run("edit.redo", &json!({})).unwrap();

        // Dropping again says nothing more in the same project.
        edit(&mut session, &b);
        let mark = session.notice_mark();
        session.undo_memory.memory = Some(room_for_one_copy(&mut session, 64));
        edit(&mut session, &c);
        assert!(session.notices_since(mark).is_empty());
        assert_eq!(session.undo_depth(), 1, "the older steps went");
        assert_eq!(value(&session), &Value::Text(c));
    }

    #[test]
    fn an_edit_that_cannot_fit_is_refused_and_changes_nothing() {
        let mut session = session(4096);
        session.undo_memory.limit = 1 << 30;
        session.undo_memory.memory = None;
        edit(&mut session, "b");
        let state = session.state;
        session.undo_memory.memory = Some(4);
        let mark = session.notice_mark();
        let err = session.run("edit.setValue", &json!({"layer": "rows", "row": 0, "field": "text", "value": "c"})).unwrap_err();
        assert!(err.contains("not enough memory to edit rows: the edit copies its rows"), "{err}");
        assert_eq!(value(&session), &Value::Text("b".into()));
        assert_eq!(session.undo_depth(), 1, "the history is kept");
        assert_eq!(session.state, state);
        let notices = session.notices_since(mark);
        assert_eq!(notices.len(), 1, "{notices:?}");
        // Commands that don't edit features still run.
        session.run("layer.visibility", &json!({"layer": "rows", "visible": false})).unwrap();
        // Unknown memory (the browser) checks nothing.
        session.undo_memory.memory = None;
        edit(&mut session, "c");
        assert_eq!(value(&session), &Value::Text("c".into()));
    }

    #[test]
    fn queued_readers_keep_one_cached_allocation_after_history_is_cleared() {
        let mut session = session(4096);
        session.undo_memory.memory = None;
        let first = session.map().layer_by_name("rows").unwrap().dataset.clone();
        let second = first.clone();
        let keys: Allocations = first.features.pieces().collect();
        let size = session.undo_memory.rows_bytes(&first.features);
        let readers = session.undo_memory.readers();
        let one = readers.retain(keys.clone());
        let two = readers.retain(keys.iter().chain(&keys).cloned().collect());
        assert_eq!(
            session.undo_memory.held(&session.project, &[], &[]),
            size + owned_buffer_bytes(&session.project) as u64,
            "live and duplicate readers share rows"
        );
        edit(&mut session, &"b".repeat(4096));
        session.clear_history();
        let live = session.map().layer_by_name("rows").unwrap().dataset.features.clone();
        let live_size = session.undo_memory.rows_bytes(&live) + owned_buffer_bytes(&session.project) as u64;
        assert!(keys.iter().all(|key| session.undo_memory.estimates.contains_key(&key.id())), "reader-only size stays cached");
        // The edit copied one column: the readers alone hold its old part, the rest is shared.
        let live_pieces: std::collections::HashSet<usize> = live.pieces().map(|p| p.id()).collect();
        let old_only = keys.iter().filter(|k| !live_pieces.contains(&k.id())).map(|k| k.measure(super::block) as u64).sum::<u64>();
        assert!(old_only > 4096 && old_only < size);
        assert_eq!(session.undo_memory.held(&session.project, &[], &[]), old_only + live_size);
        drop((one, first));
        assert_eq!(session.undo_memory.held(&session.project, &[], &[]), old_only + live_size, "another reader still owns the old rows");
        drop((two, second));
        assert_eq!(session.undo_memory.held(&session.project, &[], &[]), live_size);
    }

    #[test]
    fn queued_reader_rows_cannot_be_evicted_to_admit_an_edit() {
        let mut session = session(4096);
        session.undo_memory.memory = None;
        let snapshot = session.map().layer_by_name("rows").unwrap().dataset.clone();
        let retained = session.undo_memory.readers().retain(snapshot.features.pieces().collect());
        edit(&mut session, &"b".repeat(4096));
        session.clear_history();
        let live = session.map().layer_by_name("rows").unwrap().dataset.features.clone();
        let size = session.undo_memory.rows_bytes(&live);
        // Room for current rows and their copy, but not the old rows the reader still needs.
        let open = super::Budget::default().held(&session.project, &[], &[]);
        session.undo_memory.memory = Some(((open + size + 64) * 4).div_ceil(3) + 4);
        let p = json!({"layer":"rows", "row":0, "field":"text", "value":"c"});
        let error = session.run("edit.setValue", &p).unwrap_err();
        assert!(error.contains("not enough memory to edit rows"), "{error}");
        assert_eq!(value(&session), &Value::Text("b".repeat(4096)));
        assert_eq!(session.undo_depth(), 0);
        drop((retained, snapshot, live));
        session.run("edit.setValue", &p).unwrap();
        assert_eq!(value(&session), &Value::Text("c".into()));
    }

    #[test]
    fn redo_goes_before_undo_to_make_room() {
        let mut session = session(4096);
        session.undo_memory.limit = 1 << 30;
        session.undo_memory.memory = None;
        for text in ["b", "c", "d"] {
            edit(&mut session, &text.repeat(4096));
        }
        session.run("edit.undo", &json!({})).unwrap();
        assert_eq!((session.undo_depth(), session.can_redo()), (2, true));
        // Room for the open rows, the Undo steps and one copy: only Redo has to go.
        let rows = session.map().layer_by_name("rows").unwrap().dataset.features.clone();
        let copy = session.undo_memory.rows_bytes(&rows);
        drop(rows);
        let held = session.undo_memory.held(&session.project, &session.undo, &[]);
        session.undo_memory.memory = Some(((held + copy + 64) * 4).div_ceil(3) + 4);
        let mark = session.notice_mark();
        edit(&mut session, "e");
        let notices = session.notices_since(mark);
        assert!(notices.iter().any(|n| n.text.contains("(1 before editing rows)")), "{notices:?}");
        assert_eq!(session.undo_depth(), 3, "every Undo step is kept");
    }

    /// A session with a table of one long text, added and edited twice: three Undo steps, two of
    /// them holding their own rows.
    #[cfg(not(target_arch = "wasm32"))]
    fn table_session() -> Session {
        let mut session = Session::new(crate::Project::default());
        let text = format!("n,t\n1,{}\n", "a".repeat(4096));
        session.run("layer.addDataText", &json!({"fileName": "calc.csv", "text": text})).unwrap();
        session.undo_memory.limit = 1 << 30;
        session.undo_memory.memory = None;
        session.undo_memory.free = || None;
        for t in ["b", "c"] {
            session.run("edit.setValue", &json!({"table": "calc", "row": 0, "field": "t", "value": t.repeat(4096)})).unwrap();
        }
        session
    }

    /// Memory planned so the open rows, the copies in flight and one copy of the table fit with a
    /// little over, without the history.
    #[cfg(not(target_arch = "wasm32"))]
    fn room_for_one_table_copy(session: &mut Session) -> u64 {
        let rows = session.project.tables[0].dataset.features.clone();
        let copy = session.undo_memory.rows_bytes(&rows);
        drop(rows);
        let open =
            session.undo_memory.held(&session.project, &[], &[]) + session.undo_memory.in_flight.load(std::sync::atomic::Ordering::Relaxed);
        ((open + copy + 64) * 4).div_ceil(3) + 4
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_table_edit_run_in_the_background_is_checked_when_it_starts() {
        use crate::cmd::reads::read_ahead;
        let mut session = table_session();
        let p = json!({"table": "calc", "row": 0, "field": "n", "value": 3});
        session.undo_memory.memory = Some(4);
        let ahead = read_ahead(&mut session, "edit.setValue", &p).ok().unwrap();
        let err = ahead.refresh_table_input(&mut session).err().unwrap();
        assert!(err.contains("not enough memory to edit calc"), "{err}");
        assert_eq!(session.undo_depth(), 3, "a refused edit keeps the history");

        // Room for one copy: the history is set aside when the edit starts.
        session.undo_memory.memory = Some(room_for_one_table_copy(&mut session));
        let first = read_ahead(&mut session, "edit.setValue", &p).ok().unwrap().refresh_table_input(&mut session).ok().unwrap();
        assert_eq!(session.undo_depth(), 0);
        // A second edit starting while the first one's copy is in flight sees that copy.
        let second = read_ahead(&mut session, "edit.setValue", &p).ok().unwrap();
        let err = second.refresh_table_input(&mut session).err().unwrap();
        assert!(err.contains("not enough memory to edit calc"), "{err}");

        // Cancelled before it ran: its history comes back at the next check, as nothing else changed.
        drop(first);
        session.undo_memory.memory = Some(1 << 40);
        let ahead = read_ahead(&mut session, "edit.setValue", &p).ok().unwrap().refresh_table_input(&mut session).ok().unwrap();
        assert_eq!(session.undo_depth(), 3, "the history set aside comes back");
        assert_eq!(
            session.undo_memory.in_flight.load(std::sync::atomic::Ordering::Relaxed),
            session.undo_memory.rows_bytes(&session.project.tables[0].dataset.features.clone())
        );
        drop(ahead);
        assert_eq!(session.undo_memory.in_flight.load(std::sync::atomic::Ordering::Relaxed), 0, "the reservation ends with the edit");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn cancelled_or_failed_background_edits_republish_restored_history() {
        use crate::cmd::reads::read_ahead;
        for failed in [false, true] {
            let mut session = table_session();
            session.run("edit.undo", &json!({})).unwrap();
            session.undo_memory.memory = Some(room_for_one_table_copy(&mut session));
            let field = if failed { "missing" } else { "n" };
            let p = json!({"table": "calc", "row": 0, "field": field, "value": 3});
            let ahead = read_ahead(&mut session, "edit.setValue", &p).ok().unwrap().refresh_table_input(&mut session).ok().unwrap();
            assert_eq!((session.undo_depth(), session.can_redo()), (0, false));

            // Publish the reduced history during an unrelated command while the edit is pending.
            session.undo_memory.memory = Some(1 << 30);
            session.run("map.zoomIn", &json!({})).unwrap();
            let reduced = session.undo_memory.holding.bytes();
            if failed {
                // The worker fails before copying, so landing must return its set-aside history.
                let read = ahead.run(&rustgis_analysis::control::Control::stoppable()).unwrap();
                let error = session.finish_read(read).unwrap_err();
                assert!(error.contains("no field named 'missing'"), "{error}");
            } else {
                drop(ahead);
                session.reclaim_rooms();
            }
            assert_eq!((session.undo_depth(), session.can_redo()), (2, true));
            let restored = session.undo_memory.held(&session.project, &session.undo, &session.redo);
            assert!(restored > reduced);
            assert_eq!(session.undo_memory.holding.bytes(), restored, "failed: {failed}");
        }
    }

    #[test]
    fn cancelling_after_undo_trims_the_restored_history() {
        cancellation_after_undo("direct");
    }

    #[test]
    fn cancelling_after_undo_trims_when_a_view_reclaims_history() {
        cancellation_after_undo("view");
    }

    #[test]
    fn cancelling_after_undo_trims_when_a_refused_command_reclaims_history() {
        cancellation_after_undo("refused");
    }

    fn cancellation_after_undo(after: &str) {
        let mut session = session(5 << 10);
        session.undo_memory.memory = None;
        session.undo_memory.limit = 1 << 20;
        for (letter, len) in [("b", 5 << 10), ("c", 2 << 10), ("d", 7 << 10)] {
            edit(&mut session, &letter.repeat(len));
        }
        let full = session.undo_memory.held(&session.project, &session.undo, &[]);
        let open = session.undo_memory.held(&session.project, &[], &[]);
        session.undo_memory.limit = (full - open) as usize;
        let recent = session.undo_memory.held(&session.project, &session.undo[1..], &[]);
        let features = session.map().layers[0].dataset.features.clone();
        let copy = session.undo_memory.rows_bytes(&features);
        drop(features);
        // The copy needs the oldest of three steps set aside. Undo then replaces the
        // small newest snapshot with the larger outgoing project without changing the stamp.
        let usable = full + copy - (full - recent) / 2;
        session.undo_memory.memory = Some((usable * 4).div_ceil(3) + 4);
        let layer = session.map().layers[0].id;
        let room = session.room_for_edit("edit.setValue", true, "Edit", Some(layer), None, &json!({})).unwrap().unwrap();
        assert_eq!(room.count, 1);
        session.remember_room(&room);
        session.run("edit.undo", &json!({})).unwrap();
        assert_eq!(session.history_stamp(), room.stamp);
        assert_eq!((session.undo_depth(), session.redo.len()), (1, 1));

        drop(room);
        let mark = session.notice_mark();
        match after {
            "view" => {
                session.run("map.zoomIn", &json!({})).unwrap();
            }
            "refused" => {
                assert!(session.run("layer.visibility", &json!({"layer": "missing", "visible": false})).is_err());
            }
            _ => session.reclaim_rooms(),
        }
        assert!(!session.room_pending());
        assert_eq!((session.undo_depth(), session.redo.len()), (1, 1));
        let held = session.undo_memory.held(&session.project, &session.undo, &session.redo);
        let open = session.undo_memory.held(&session.project, &[], &[]);
        assert!(held - open <= session.undo_memory.limit as u64);
        assert_eq!(session.undo_memory.holding.bytes(), held);
        let notices: Vec<_> = session.notices_since(mark).iter().filter(|notice| !notice.error).collect();
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].text.starts_with("Undo history is limited by memory"));
        session.run("edit.redo", &json!({})).unwrap();
        assert_eq!(value(&session), &Value::Text("d".repeat(7 << 10)));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_background_table_edit_frees_the_history_when_it_copies_and_says_so() {
        use crate::cmd::reads::read_ahead;
        let mut session = table_session();
        let p = json!({"table": "calc", "row": 0, "field": "t", "value": "d"});
        session.undo_memory.memory = Some(room_for_one_table_copy(&mut session));
        let mark = session.notice_mark();
        let ahead = read_ahead(&mut session, "edit.setValue", &p).ok().unwrap().refresh_table_input(&mut session).ok().unwrap();
        let read = ahead.run(&rustgis_analysis::control::Control::stoppable()).ok().unwrap();
        session.finish_read(read).unwrap();
        assert_eq!(session.project.tables[0].dataset.features[0].attrs[1], Value::Text("d".into()));
        let notices = session.notices_since(mark);
        assert!(notices.iter().any(|n| n.text.contains("(3 before editing calc)")), "{notices:?}");
        assert_eq!(session.undo_depth(), 1, "the edit's own step");
        assert_eq!(session.undo_memory.in_flight.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_second_background_edit_needing_history_waits_for_the_first() {
        use crate::cmd::reads::read_ahead;
        let mut session = table_session();
        // A small table to edit: its copy is far smaller than a step of `calc`'s rows.
        session.run("layer.addDataText", &json!({"fileName": "tiny.csv", "text": "n\n1\n"})).unwrap();
        let p = json!({"table": "tiny", "row": 0, "field": "n", "value": 3});
        let tiny = session.project.tables.iter().find(|t| t.dataset.name == "tiny").unwrap().dataset.features.clone();
        let small = session.undo_memory.rows_bytes(&tiny);
        drop(tiny);
        // The first edit can keep the two newest steps. The second can fit if it sets
        // those aside too, while the first edit's reservation still holds the older steps.
        let open = session.undo_memory.held(&session.project, &[], &[]);
        let full = session.undo_memory.held(&session.project, &session.undo, &[]);
        let recent = session.undo_memory.held(&session.project, &session.undo[2..], &[]);
        let usable = recent.max(open + (full - recent)) + 2 * small;
        session.undo_memory.memory = Some((usable * 4).div_ceil(3) + 4);
        let first = read_ahead(&mut session, "edit.setValue", &p).ok().unwrap().refresh_table_input(&mut session).ok().unwrap();
        let (depth, in_flight) = (session.undo_depth(), session.undo_memory.in_flight.load(std::sync::atomic::Ordering::Relaxed));
        assert_eq!(depth, 2, "calc's addition and first edit are aside");
        assert!(in_flight > small, "the steps aside are counted with the copy: {in_flight}");
        let err = read_ahead(&mut session, "edit.setValue", &p).ok().unwrap().refresh_table_input(&mut session).err().unwrap();
        assert!(err.contains("while another edit is running"), "{err}");
        assert_eq!(session.undo_depth(), depth, "what the second set aside is back");
        assert_eq!(session.undo_memory.in_flight.load(std::sync::atomic::Ordering::Relaxed), in_flight);
        drop(first);
        session.reclaim_rooms();
        assert_eq!(session.undo_depth(), 4);
        assert_eq!(session.undo_memory.in_flight.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_layer_edit_waiting_in_the_background_is_refused_once_its_layer_changed() {
        use crate::cmd::reads::read_ahead;
        let mut session = Session::new(crate::Project::default());
        let text = json!({"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {"day": "01/02/2024"},
            "geometry": {"type": "Point", "coordinates": [10.01, 45.01]}}]})
        .to_string();
        session.run("layer.addDataText", &json!({"fileName": "dated.geojson", "text": text})).unwrap();
        session.run("edit.enable", &json!({"on": true})).unwrap();
        let p = json!({"layer": "dated", "field": "day", "type": "date", "format": "%m/%d/%Y"});
        let ahead = read_ahead(&mut session, "edit.convertField", &p).ok().unwrap();
        session.run("edit.setValue", &json!({"layer": "dated", "row": 0, "field": "day", "value": "02/03/2024"})).unwrap();
        let err = ahead.refresh_table_input(&mut session).err().unwrap();
        assert!(err.contains("the layer changed while the edit was waiting"), "{err}");
        // Unchanged, it starts.
        let ahead = read_ahead(&mut session, "edit.convertField", &p).ok().unwrap();
        assert!(ahead.refresh_table_input(&mut session).is_ok());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_cancelled_background_edit_gives_its_history_back_or_says_it_went() {
        use crate::cmd::reads::read_ahead;
        let p = json!({"table": "calc", "row": 0, "field": "n", "value": 3});

        // Cancelled before copying, nothing else done: Undo has its steps again at once.
        let mut session = table_session();
        session.undo_memory.memory = Some(room_for_one_table_copy(&mut session));
        let ahead = read_ahead(&mut session, "edit.setValue", &p).ok().unwrap().refresh_table_input(&mut session).ok().unwrap();
        assert_eq!(session.undo_depth(), 0);
        drop(ahead);
        let mark = session.notice_mark();
        session.run("edit.undo", &json!({})).unwrap();
        assert_eq!(session.undo_depth(), 2, "three came back, one was undone");
        assert!(session.notices_since(mark).is_empty());

        // The project changed meanwhile: the steps can't go back in place, and that is said.
        let mut session = table_session();
        session.undo_memory.memory = Some(room_for_one_table_copy(&mut session));
        let ahead = read_ahead(&mut session, "edit.setValue", &p).ok().unwrap().refresh_table_input(&mut session).ok().unwrap();
        session.undo_memory.memory = None;
        session.run("layer.addDataText", &json!({"fileName": "other.csv", "text": "a\n1\n"})).unwrap();
        drop(ahead);
        let mark = session.notice_mark();
        session.run("layer.addDataText", &json!({"fileName": "third.csv", "text": "a\n1\n"})).unwrap();
        let notices = session.notices_since(mark);
        assert!(notices.iter().any(|n| n.text.contains("background edit of calc is dropped (3 Undo or Redo steps)")), "{notices:?}");
        assert!(!notices.iter().any(|n| n.text.contains("make room")), "{notices:?}");
        assert_eq!(session.undo_depth(), 2, "only the two later steps");
    }

    #[test]
    fn an_edit_of_a_row_past_the_end_keeps_the_history_set_aside_for_it() {
        let mut session = session(4096);
        session.undo_memory.limit = 1 << 30;
        session.undo_memory.memory = None;
        for text in ["b", "c"] {
            edit(&mut session, &text.repeat(4096));
        }
        session.run("edit.undo", &json!({})).unwrap();
        session.undo_memory.memory = Some(room_for_one_copy(&mut session, 64));
        let mark = session.notice_mark();
        let err = session.run("edit.setValue", &json!({"layer": "rows", "row": 5, "field": "text", "value": "x"})).unwrap_err();
        assert!(err.contains("no such row"), "{err}");
        assert_eq!((session.undo_depth(), session.can_redo()), (1, true), "Undo and Redo are kept");
        assert!(!session.notices_since(mark).iter().any(|n| n.text.contains("make room")));
    }

    #[test]
    fn a_failed_edit_keeps_the_history_set_aside_for_it() {
        let mut session = session(4096);
        session.undo_memory.limit = 1 << 30;
        session.undo_memory.memory = None;
        for text in ["b", "c"] {
            edit(&mut session, &text.repeat(4096));
        }
        session.undo_memory.memory = Some(room_for_one_copy(&mut session, 64));
        let mark = session.notice_mark();
        // An unknown field fails before anything is written.
        assert!(session.run("edit.setValue", &json!({"layer": "rows", "row": 0, "field": "nope", "value": "x"})).is_err());
        assert_eq!(session.undo_depth(), 2, "nothing was copied, so nothing was dropped");
        assert!(!session.notices_since(mark).iter().any(|n| n.text.contains("make room")));
        // The same edit with a real field copies, and drops them.
        edit(&mut session, "d");
        assert_eq!(session.undo_depth(), 1);
        assert!(session.notices_since(mark).iter().any(|n| n.text.contains("(2 before editing rows)")));
    }

    #[test]
    fn shape_edits_that_change_nothing_keep_the_history_set_aside_for_them() {
        let mut session = session(4096);
        session.undo_memory.limit = 1 << 30;
        session.undo_memory.memory = None;
        // A selection with no shape, so Move changes nothing.
        let id = session.map().layer_by_name("rows").unwrap().id;
        let layer = session.map_mut().layer_mut(id).unwrap();
        layer.dataset.features.set_geometry(0, None, &mut rustgis_data::ZmDrops::default());
        layer.selection = vec![0];
        session.active_layer = Some(id);
        for text in ["b", "c"] {
            edit(&mut session, &text.repeat(4096));
        }
        session.undo_memory.memory = Some(room_for_one_copy(&mut session, 64));
        let mark = session.notice_mark();
        let point = json!({"type": "Point", "coordinates": [1.0, 1.0]});
        let err = session.run("edit.setGeometry", &json!({"layer": "rows", "row": 5, "geometry": point})).unwrap_err();
        assert!(err.contains("no such row"), "{err}");
        assert_eq!(session.undo_depth(), 2, "Set Geometry of a row past the end keeps the history");
        let err = session.run("edit.move", &json!({"dx": 1.0, "dy": 1.0})).unwrap_err();
        assert!(err.contains("nothing selected"), "{err}");
        assert_eq!(session.undo_depth(), 2, "Move that changes nothing keeps the history");
        assert!(!session.notices_since(mark).iter().any(|n| n.text.contains("make room")));
    }

    /// After each command a session says what it holds to the process-wide figure the memory
    /// limits plan with, and takes it back when dropped; a background copy counts until it is
    /// dropped; where the memory isn't known nothing is measured (#2431).
    #[test]
    fn a_session_says_what_it_holds_for_the_limits() {
        let mut session = session(4096);
        session.undo_memory.memory = Some(1 << 40);
        edit(&mut session, "b");
        let held = session.undo_memory.held(&session.project, &session.undo, &session.redo);
        assert!(held > 4096, "{held}");
        assert_eq!(session.undo_memory.holding.bytes(), held);
        let copy = session.undo_memory.reserve(1 << 20);
        assert_eq!(copy._held.bytes(), 1 << 20, "a copy being made is counted");
        drop(copy);
        // Unknown memory: what was said stays as it was, and nothing is measured.
        let mut unknown = self::session(4096);
        unknown.undo_memory.memory = None;
        edit(&mut unknown, "c");
        assert_eq!(unknown.undo_memory.holding.bytes(), 0);
    }

    /// The computer's free memory bounds an edit's copy too, when other programs use most of it
    /// (#2431): history set aside counts as free for the copy, as the copy reuses its memory; an
    /// edit whose copy doesn't fit in what is free even then is refused, saying so.
    #[test]
    fn an_edit_fits_in_what_the_computer_has_free() {
        let mut session = session(4096);
        session.undo_memory.limit = 1 << 30;
        session.undo_memory.memory = None;
        for text in ["b", "c"] {
            edit(&mut session, &text.repeat(4096));
        }
        // Plenty planned for (1 TiB), but only the margin and a little free.
        session.undo_memory.memory = Some(1 << 40);
        session.undo_memory.free = || Some(rustgis_data::memory::margin(1 << 40) + 64);
        let mark = session.notice_mark();
        edit(&mut session, "d");
        assert!(session.undo_depth() < 3, "older steps were dropped for the copy");
        assert!(session.notices_since(mark).iter().any(|n| n.text.contains("make room")));
        // Nothing free beyond the margin and no history to set aside: refused, saying why.
        session.clear_history();
        session.undo_memory.free = || Some(rustgis_data::memory::margin(1 << 40));
        let err = session.run("edit.setValue", &json!({"layer": "rows", "row": 0, "field": "text", "value": "e"})).unwrap_err();
        assert!(err.contains("the computer has only about") && err.contains("as other programs"), "{err}");
        assert_eq!(value(&session), &Value::Text("d".into()), "nothing changed");
        // Less free than the margin: steps set aside make room only beyond it, so an edit that
        // fits in them alone is refused, with the history left as it is.
        for text in ["f", "g"] {
            session.undo_memory.memory = None;
            edit(&mut session, &text.repeat(4096));
        }
        session.undo_memory.memory = Some(1 << 40);
        session.undo_memory.free = || Some(rustgis_data::memory::margin(1 << 40) - (1 << 20));
        let depth = session.undo_depth();
        let err = session.run("edit.setValue", &json!({"layer": "rows", "row": 0, "field": "text", "value": "h"})).unwrap_err();
        assert!(err.contains("the computer has only about"), "{err}");
        assert_eq!(session.undo_depth(), depth, "the history is left as it is");
        assert_eq!(value(&session), &Value::Text("g".repeat(4096)), "nothing changed");
    }

    /// Undo and Redo copy no rows and aren't checked (they are registered as `.view()`, so they
    /// don't count as edits): they run when even one copy of the active layer doesn't fit, as the
    /// way back from an edit (#2431).
    #[test]
    fn undo_and_redo_run_when_an_edit_would_not_fit() {
        let mut session = session(4096);
        session.undo_memory.limit = 1 << 30;
        session.undo_memory.memory = None;
        for text in ["b", "c"] {
            edit(&mut session, &text.repeat(4096));
        }
        session.active_layer = Some(session.map().layer_by_name("rows").unwrap().id);
        session.undo_memory.memory = Some(4);
        assert!(session.run("edit.setValue", &json!({"layer": "rows", "row": 0, "field": "text", "value": "d"})).is_err());
        session.run("edit.undo", &json!({})).unwrap();
        assert_eq!(value(&session), &Value::Text("b".repeat(4096)));
        session.run("edit.redo", &json!({})).unwrap();
        assert_eq!(value(&session), &Value::Text("c".repeat(4096)));
        assert_eq!((session.undo_depth(), session.can_redo()), (2, false));
    }

    #[test]
    fn paste_special_is_not_measured_by_the_active_layer() {
        let mut session = session(4096);
        session.undo_memory.memory = Some(4);
        let id = Some(session.map().layer_by_name("rows").unwrap().id);
        assert!(matches!(session.room_for_edit("edit.pasteSpecial", true, "Paste Special", id, None, &json!({})), Ok(None)));
        assert!(session.room_for_edit("edit.paste", true, "Paste", id, None, &json!({})).is_err());
        // Editing settings copy no rows.
        for command in ["edit.elevation", "edit.groundToGrid"] {
            assert!(matches!(session.room_for_edit(command, true, "Settings", id, None, &json!({})), Ok(None)), "{command}");
        }
    }

    /// Delete copies every selected layer's rows, so its memory gate sums all of them rather than
    /// picking one layer by map order.
    #[test]
    fn delete_memory_gate_sums_every_selected_layer() {
        use rustgis_data::{Coord, Geometry};
        let mut session = session(4096);
        session.undo_memory.memory = None;
        let big = session.map().layer_by_name("rows").unwrap().id;
        let mut tiny_ds = Dataset::new("tiny", GeometryType::Point, vec![Field::new("text", FieldType::Text)]);
        tiny_ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text("x".into())]);
        let tiny = session.map_mut().add_dataset(tiny_ds);
        let big_bytes = session.undo_memory.rows_bytes(&session.map().layer(big).unwrap().dataset.features.clone());
        let tiny_bytes = session.undo_memory.rows_bytes(&session.map().layer(tiny).unwrap().dataset.features.clone());
        assert!(big_bytes > tiny_bytes * 4, "big={big_bytes}, tiny={tiny_bytes}");
        let open = session.undo_memory.held(&session.project, &[], &[]);
        // Budget admits a copy of `tiny` alone, but not `big` + `tiny` together.
        let need_tiny = open + tiny_bytes + 64;
        let need_both = open + big_bytes + tiny_bytes;
        assert!(need_tiny < need_both);
        session.undo_memory.memory = Some((need_tiny * 4).div_ceil(3) + 4);
        assert!(rustgis_data::memory::usable(session.undo_memory.memory).unwrap() < need_both);

        session.active_layer = Some(big);
        session.map_mut().layer_mut(big).unwrap().selection = vec![0];
        session.map_mut().layer_mut(tiny).unwrap().selection = vec![0];
        let err = session.run("edit.delete", &json!({})).unwrap_err();
        assert!(err.contains("not enough memory to edit 2 layers: the edit copies their rows"), "{err}");
        assert_eq!(session.map().layer(big).unwrap().dataset.features.len(), 1);
        assert_eq!(session.map().layer(tiny).unwrap().dataset.features.len(), 1);

        // Move copies both layers' rows too (#6053).
        let err = session.run("edit.move", &json!({"dx": 10, "dy": 0})).unwrap_err();
        assert!(err.contains("not enough memory to edit 2 layers: the edit copies their rows"), "{err}");

        // Selecting only `tiny` still fits under the same budget.
        session.map_mut().layer_mut(big).unwrap().selection.clear();
        assert_eq!(session.run("edit.delete", &json!({})), Ok(json!({"deleted": 1})));
        assert_eq!(session.map().layer(big).unwrap().dataset.features.len(), 1);
        assert!(session.map().layer(tiny).unwrap().dataset.features.is_empty());
    }

    /// Under one limit, Move of the larger layer alone fits and Move of both layers doesn't: their
    /// bytes are summed (#6053).
    #[test]
    fn move_memory_gate_sums_both_layers_where_the_larger_alone_fits() {
        use rustgis_data::{Coord, Geometry};
        let mut session = session(4096);
        session.undo_memory.memory = None;
        let big = session.map().layer_by_name("rows").unwrap().id;
        let mut other_ds = Dataset::new("other", GeometryType::Point, vec![Field::new("text", FieldType::Text)]);
        other_ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text("x".repeat(2048))]);
        let other = session.map_mut().add_dataset(other_ds);
        let big_bytes = session.undo_memory.rows_bytes(&session.map().layer(big).unwrap().dataset.features.clone());
        let other_bytes = session.undo_memory.rows_bytes(&session.map().layer(other).unwrap().dataset.features.clone());
        assert!(big_bytes > other_bytes && other_bytes > 128, "big={big_bytes}, other={other_bytes}");
        let need_big = session.undo_memory.held(&session.project, &[], &[]) + big_bytes + 64;
        session.undo_memory.memory = Some((need_big * 4).div_ceil(3) + 4);
        session.active_layer = Some(big);
        session.map_mut().layer_mut(big).unwrap().selection = vec![0];
        session.map_mut().layer_mut(other).unwrap().selection = vec![0];
        let err = session.run("edit.move", &json!({"dx": 10, "dy": 0})).unwrap_err();
        assert!(err.contains("not enough memory to edit 2 layers: the edit copies their rows"), "{err}");

        session.map_mut().layer_mut(other).unwrap().selection.clear();
        let ran = session.run("edit.move", &json!({"dx": 10, "dy": 0}));
        assert!(ran.is_ok(), "{ran:?}");
    }

    /// Move leaves a row without a geometry as it is, so its layer isn't counted (#6053).
    #[test]
    fn move_memory_gate_leaves_out_rows_without_a_geometry() {
        use rustgis_data::{Coord, Geometry};
        let mut session = session(4096);
        session.undo_memory.memory = None;
        let bare = session.map().layer_by_name("rows").unwrap().id;
        let mut bare_ds = Dataset::new("bare", GeometryType::Point, vec![Field::new("text", FieldType::Text)]);
        bare_ds.push(None, vec![Value::Text("x".repeat(1 << 16))]);
        let big = session.map_mut().add_dataset(bare_ds);
        let mut tiny_ds = Dataset::new("tiny", GeometryType::Point, vec![Field::new("text", FieldType::Text)]);
        tiny_ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text("x".into())]);
        let tiny = session.map_mut().add_dataset(tiny_ds);
        let tiny_bytes = session.undo_memory.rows_bytes(&session.map().layer(tiny).unwrap().dataset.features.clone());
        let need_tiny = session.undo_memory.held(&session.project, &[], &[]) + tiny_bytes + 64;
        session.undo_memory.memory = Some((need_tiny * 4).div_ceil(3) + 4);
        session.active_layer = Some(tiny);
        session.map_mut().layer_mut(bare).unwrap().selection.clear();
        session.map_mut().layer_mut(big).unwrap().selection = vec![0];
        session.map_mut().layer_mut(tiny).unwrap().selection = vec![0];
        let ran = session.run("edit.move", &json!({"dx": 10, "dy": 0}));
        assert!(ran.is_ok(), "{ran:?}");
    }

    /// Preflighting a single-layer delete refuses before narrowing selections when the layer does
    /// not fit in memory, keeping Undo, Redo, selections and the journal state untouched.
    #[test]
    fn check_layer_delete_refuses_under_tight_memory_without_mutating_history() {
        let mut session = session(4096);
        session.undo_memory.memory = None;
        let big = session.map().layer_by_name("rows").unwrap().id;
        edit(&mut session, "b");
        session.run("edit.undo", &json!({})).unwrap();
        assert!(session.can_redo());
        let state_before = session.state();
        let depth_before = session.undo_depth();
        session.undo_memory.memory = Some(4);
        let err = session.check_layer_delete(big).unwrap_err();
        assert!(err.contains("not enough memory to edit rows: the edit copies its rows"), "{err}");
        assert_eq!(session.state(), state_before);
        assert_eq!(session.undo_depth(), depth_before);
        assert!(session.can_redo(), "Redo history stays intact");
    }

    #[test]
    fn trim_retains_cached_estimates_for_checkpoint_only_allocations() {
        let mut session = session(4096);
        session.undo_memory.memory = None;
        session.run("project.checkpoint", &json!({"name": "a"})).unwrap();
        let keys: Vec<_> = session.undo_memory.checkpoints[0].memory.rows.clone();
        assert!(!keys.is_empty());
        // Remove the layer and drop all Undo snapshots so every piece is held only by the checkpoint.
        session.run("layer.remove", &json!({"layer": "rows"})).unwrap();
        session.undo.clear();
        let _ = session.undo_memory.checkpoint_sizes(&session.project);
        assert!(keys.iter().all(|k| session.undo_memory.estimates.contains_key(&k.id())));
        session.undo_memory.trim(&session.project, &mut session.undo, &mut session.redo);
        assert!(keys.iter().all(|k| session.undo_memory.estimates.contains_key(&k.id())));
    }

    #[test]
    fn make_room_reserves_only_set_aside_history_and_recomputes_room_after_checkpoint_eviction() {
        let mut session = session(4096);
        session.undo_memory.memory = None;
        session.run("project.checkpoint", &json!({"name": "cp"})).unwrap();
        edit(&mut session, "b");
        edit(&mut session, "c");
        let with_all = session.undo_memory.held(&session.project, &session.undo, &session.redo);
        let open_with_cp = session.undo_memory.held(&session.project, &[], &[]);
        let (live_only, with_history_no_cp) = {
            let kept = std::mem::take(&mut session.undo_memory.checkpoints);
            let live_only = session.undo_memory.held(&session.project, &[], &[]);
            let with_history_no_cp = session.undo_memory.held(&session.project, &session.undo, &session.redo);
            session.undo_memory.checkpoints = kept;
            (live_only, with_history_no_cp)
        };
        assert!(open_with_cp > live_only);
        assert!(with_all > with_history_no_cp);
        assert!(with_history_no_cp > live_only);
        // Choose `copy` and `usable` so `open_with_cp + copy > usable` (forces checkpoint eviction)
        // and `with_history_no_cp + copy > usable` (also sets aside Undo history), while
        // `live_only + copy <= usable` (succeeds after both).
        let cp_bytes = open_with_cp - live_only;
        let history_bytes = with_history_no_cp - live_only;
        let copy = cp_bytes.max(history_bytes) + 64;
        let target_usable = live_only + copy + history_bytes / 2;
        assert!(target_usable < open_with_cp + copy);
        assert!(target_usable < with_history_no_cp + copy);
        // Binary-search physical memory whose `usable` equals `target_usable` (or just above).
        let (mut low, mut high) = (0u64, 1u64 << 40);
        while low < high {
            let mid = (low + high) / 2;
            if rustgis_data::memory::usable(Some(mid)).is_some_and(|u| u >= target_usable) {
                high = mid;
            } else {
                low = mid + 1;
            }
        }
        session.undo_memory.memory = Some(low);
        let usable = rustgis_data::memory::usable(session.undo_memory.memory).unwrap();
        assert!(usable < open_with_cp + copy && usable < with_history_no_cp + copy);
        let (aside, _) = session
            .undo_memory
            .make_room(&session.project, &mut session.undo, &mut session.redo, copy, |_, _| Ok(None), session.state)
            .ok()
            .expect("make_room should succeed");
        assert_eq!(session.undo_memory.dropped_checkpoints, ["cp"]);
        let aside = aside.expect("undo history should also be set aside");
        let reserved = session.undo_memory.in_flight.load(std::sync::atomic::Ordering::Relaxed);
        let after = session.undo_memory.held(&session.project, &session.undo, &session.redo);
        assert_eq!(reserved, with_history_no_cp.saturating_sub(after));
        assert_eq!(aside.room, usable.saturating_sub(with_history_no_cp));
    }
}
