//! Required capabilities at saved-document boundaries. The derived Project fields stay the
//! serialization source of truth; the header is computed from the payload, never cached.

use rustgis_map::{Layer, Map, effects::Blend, raster::RasterRenderer};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::{Borrow, Cow};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use super::{FORMAT, ModelGraph, ModelNodeKind, ModelStep, Project};
use crate::cmd::exports::Output;
use crate::model::step_needs_layer_lists;

impl Serialize for Project {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Document<'a> {
            #[serde(skip_serializing_if = "Vec::is_empty")]
            requires: Vec<&'static str>,
            #[serde(flatten, with = "Project")]
            project: &'a Project,
        }
        Document { requires: self.required_capabilities(), project: self }.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Project {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Project::deserialize(deserializer)
    }
}

impl Project {
    /// Required features of all saved maps, snapshots and replayable commands/scripts.
    pub(crate) fn required_capabilities(&self) -> Vec<&'static str> {
        self.required_capabilities_at(0, &OpenedReads::default())
    }

    /// [`Project::required_capabilities`] of a project opened `depth` levels down by saved steps
    /// ([`collect_opened_project`]).
    fn required_capabilities_at(&self, depth: usize, reads: &OpenedReads) -> Vec<&'static str> {
        let mut required = map_capabilities(self.maps.iter().chain(self.offline_areas.iter().map(|a| &a.data)));
        if !self.origin_id.is_empty() || self.field_origin.is_some() || self.offline_areas.iter().any(|area| !area.id.is_empty()) {
            required.push("field-origin");
        }
        // A return check an older reader would drop on saving, and then accept any copy.
        if self.field_origin.as_ref().is_some_and(|origin| !origin.generation.is_empty())
            || self.offline_areas.iter().any(|area| !area.generation.is_empty())
        {
            required.push("field-generation");
        }
        // A package's identity and the packages already brought back: an older reader would drop
        // them on saving, and then apply a package's changes twice.
        if self.field_origin.as_ref().is_some_and(|origin| !origin.package.is_empty() || !origin.ids.is_empty())
            || self.offline_areas.iter().any(|area| !area.returned.is_empty() || !area.ids.is_empty())
        {
            required.push("field-package");
        }
        if self.offline_areas.iter().any(|area| !area.conflicts.is_empty()) {
            required.push(super::FIELD_CONFLICTS);
        }
        // A table saved in a coordinate system of its own, as a layer's is (map_capabilities).
        if !required.contains(&super::NATIVE_COORDINATES) && self.tables.iter().any(|t| held_natively(&t.dataset)) {
            required.push(super::NATIVE_COORDINATES);
        }
        if !required.contains(&super::CRS_BLOCK) && self.tables.iter().any(|t| has_crs_block(&t.dataset)) {
            required.push(super::CRS_BLOCK);
        }
        if !required.contains(&super::POLYGON_ON_LEFT) && self.tables.iter().any(|t| t.dataset.polygon_on_left) {
            required.push(super::POLYGON_ON_LEFT);
        }
        if !required.contains(&super::FEATURE_HEIGHTS)
            && (self.tables.iter().any(|t| t.dataset.saves_zm())
                || self.offline_areas.iter().flat_map(|a| &a.conflicts).any(|c| c.z.is_some() || c.m.is_some()))
        {
            required.push(super::FEATURE_HEIGHTS);
        }
        if !required.contains(&super::DBF_ENCODING) && self.tables.iter().any(|t| t.dataset.dbf_encoding.is_some()) {
            required.push(super::DBF_ENCODING);
        }
        if !required.contains(&super::FIELD_TIME_ZONE) && self.tables.iter().any(|t| has_field_time_zone(&t.dataset)) {
            required.push(super::FIELD_TIME_ZONE);
        }
        if !required.contains(&super::TABLE_DEFINITION_QUERY)
            && self.tables.iter().any(|t| t.definition_query.as_deref().is_some_and(|q| !q.trim().is_empty()))
        {
            required.push(super::TABLE_DEFINITION_QUERY);
        }
        if self.coordinate_system.is_some() {
            required.push(super::PROJECT_CRS);
        }
        if self.saved_open_layout().is_some() {
            required.push(super::PROJECT_OPEN_LAYOUT);
        }
        if self.shared.iter().any(|item| item.remote.is_some()) {
            required.push(super::SHARED_ITEM_REMOTE);
        }
        if self.shared.iter().any(|item| item.kind == crate::cmd::geolens::MAP_KIND && item.remote.is_some()) {
            required.push(super::SHARED_ITEM_MAP);
        }
        for name in style_capabilities(&self.styles) {
            if !required.contains(&name) {
                required.push(name);
            }
        }
        if self.models.iter().any(|m| model_needs_layer_lists(&m.steps, m.graph.as_ref())) {
            required.push(MODEL_LAYER_LISTS);
        }
        // One walk over the saved commands for every check: a notebook's lines are parsed on each
        // walk, and a walk for each check made saving a 10,000-line notebook take 0.7 s. The walk
        // doesn't depend on the check, so this finds what a walk for each would.
        let inline = InlineWalkGuard::enter(reads);
        let found = RefCell::new(vec![false; COMMAND_CAPABILITIES.len()]);
        // And what a project, model, task or notebook that a saved step opens from its text requires
        // (#3462, #3476).
        let opened = RefCell::new(Vec::new());
        self.uses_commands(&|id: &str, params: &Value| {
            {
                let mut hits = found.borrow_mut();
                for (hit, &(_, uses)) in hits.iter_mut().zip(COMMAND_CAPABILITIES) {
                    *hit = *hit || uses(id, params);
                }
            }
            inline.sync_and_clear(reads);
            collect_opened_project(&opened, reads, depth, id, params);
            inline.sync_remaining_from(reads);
            false
        });
        let commands: Vec<&'static str> =
            COMMAND_CAPABILITIES.iter().zip(found.into_inner()).filter_map(|(&(name, _), hit)| hit.then_some(name)).collect();
        required.extend(commands.into_iter().filter(|name| !required.contains(name)).collect::<Vec<_>>());
        merge_opened(&mut required, opened);
        inline.finish(reads, &mut required);
        let export_order = &command_uses_table_export_order;
        if self
            .tasks
            .iter()
            .any(|task| task.steps.iter().any(|s| read_as_task_step(&s.command) && command_uses(export_order, &s.command, &s.params)))
            || self.gp_history.iter().any(|record| {
                command_uses(export_order, &record.id, &record.params)
                    || record.command.as_ref().is_some_and(|(id, params)| command_uses(export_order, id, params))
            })
            || self.notebooks.iter().any(|notebook| {
                notebook.language().is_none()
                    && notebook
                        .cells
                        .iter()
                        .any(|cell| cell.kind == crate::cmd::notebook::CellKind::Code && script_uses(&cell.source, export_order))
            })
        {
            // The walk over opened documents may have added it already.
            if !required.contains(&"table-export-order") {
                required.push("table-export-order");
            }
        }
        // Saved layouts as well as saved commands: an older reader keeps neither.
        for name in layout_capabilities(&self.layouts) {
            if !required.contains(&name) {
                required.push(name);
            }
        }
        // A colorbar of a vector layer's classes (#5197), which an older reader draws empty.
        if !required.contains(&COLORBAR_CLASSES) && colorbars_of_classes(&self.layouts, &self.maps) {
            required.push(COLORBAR_CLASSES);
        }
        // A presentation's map page draws its title over its map frame, where a layer statistic is
        // filled in (#2853); the title of a page with no map frame is drawn as written.
        if !required.contains(&"layout-text-statistics") && self.presentations.iter().any(presentation_uses_text_statistics) {
            required.push("layout-text-statistics");
        }
        // A coordinate system whose PROJ definition, which an older reader reads, doesn't place
        // points as its WKT does (angles in grads, a datum transformation the definition can't
        // hold).
        if project_any_saved_crs(self, rustgis_data::raster::Crs::needs_wkt) && !required.contains(&"crs-wkt") {
            required.push("crs-wkt");
        }
        // A local engineering drawing (#1971), which an older reader would put on the globe.
        let engineering = self.maps.iter().chain(self.offline_areas.iter().map(|a| &a.data)).any(uses_engineering)
            || project_any_saved_crs(self, |c| c == rustgis_data::raster::Crs::Engineering);
        if engineering && !required.contains(&super::ENGINEERING_CRS) {
            required.push(super::ENGINEERING_CRS);
        }
        required
    }

    /// Apply the same capability predicate to every replayable project container.
    fn uses_commands(&self, uses: &impl Fn(&str, &Value) -> bool) -> bool {
        self.models.iter().any(|m| model_uses(&m.steps, m.graph.as_ref(), uses))
            || self.tasks.iter().any(|t| t.steps.iter().any(|s| read_as_task_step(&s.command) && command_uses(uses, &s.command, &s.params)))
            || self.gp_history.iter().any(|h| {
                command_uses(uses, if h.id.is_empty() { &h.tool } else { &h.id }, &h.params)
                    || h.command.as_ref().is_some_and(|(id, params)| command_uses(uses, id, params))
            })
            || self.notebooks.iter().any(|n| {
                n.language().is_none()
                    && n.cells.iter().any(|c| c.kind == crate::cmd::notebook::CellKind::Code && script_uses(&c.source, uses))
            })
    }
}

/// Capabilities required to run `steps` (command + params pairs), such as keyboard shortcut
/// bindings saved to a shortcut file or preferences (#2642).
pub fn commands_capabilities<'a>(steps: impl IntoIterator<Item = (&'a str, &'a Value)>) -> Vec<&'static str> {
    commands_capabilities_at(steps, 0, &OpenedReads::default())
}

/// Capabilities in `requires` that this build of RustGIS does not know (#2642).
pub fn unknown_capabilities<'a>(requires: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    requires.into_iter().filter(|cap| !super::CAPABILITIES.contains(cap)).collect()
}

/// What a task saved on its own needs: what a project saves for its tasks' steps (a `model.run`
/// given its graph inline, and a script line, included), in the order its list has them.
pub(crate) fn task_capabilities(steps: &[super::TaskStep]) -> Vec<&'static str> {
    commands_capabilities_at(
        steps.iter().filter(|s| read_as_task_step(&s.command)).map(|s| (s.command.as_str(), &s.params)),
        0,
        &OpenedReads::default(),
    )
}

/// What saved styles use that an older reader would apply without: what a project requires for
/// its styles, and a step for a style file it gives.
fn style_capabilities(styles: &[super::StyleItem]) -> Vec<&'static str> {
    let labels = || styles.iter().flat_map(|s| s.labels.in_order());
    [
        // Saved symbology keeps its images too.
        (styles.iter().any(|s| s.renderer.has_picture_markers()), "picture-markers"),
        (styles.iter().any(|s| s.renderer.any_picture(svg_picture)), "svg-markers"),
        // And its class order (#3319): an older reader would apply the style with the classes sorted.
        (styles.iter().any(|s| keeps_class_order(&s.renderer)), UNIQUE_KEEP_ORDER),
        // And its heading (#2549): an older reader would apply the style without it.
        (styles.iter().any(|s| has_heading(&s.renderer)), super::UNIQUE_HEADING),
        // And the values its legend of sizes draws (#3388): an older reader would apply the style without them.
        (styles.iter().any(|s| lists_legend_values(&s.renderer)), super::SIZE_LEGEND_VALUES),
        (styles.iter().any(|s| s.renderer.normalization().is_some()), super::GRADUATED_NORMALIZATION),
        // And its classes switched off: an older reader would apply the style with them grouped.
        (styles.iter().any(|s| s.renderer.has_off()), super::CLASSES_OFF),
        // And its classes' fill levels: an older reader would apply the style without them.
        (styles.iter().any(|s| s.renderer.any_class_fills(sets_fill_level)), super::FILL_LEVELS),
        // And its classes' arrows: an older reader would apply the style with plain lines.
        (styles.iter().any(|s| s.renderer.any_class_strokes(rustgis_map::symbology::strokes_have_arrows)), super::LINE_ARROWS),
        // And its classes' gradients: an older reader would apply the style in one colour.
        (styles.iter().any(|s| s.renderer.any_class_strokes(rustgis_map::symbology::strokes_have_gradients)), super::LINE_GRADIENTS),
        // And its label guide line (#2262): an older reader would apply the style without it.
        (labels().any(|c| c.guide.is_some()), "label-guide"),
        // And its obstacle weight (#3526): an older reader would apply the style without it.
        (styles.iter().any(|s| s.labels.obstacle_weight > 0), "label-obstacles"),
        // And its labels' weights (#2803), clearances (#2828) and duplicate removal (#2847), for
        // the same reason.
        (labels().any(|c| c.weight != rustgis_map::symbology::DEFAULT_LABEL_WEIGHT), "label-weight"),
        (labels().any(|c| c.clearance != rustgis_map::symbology::DEFAULT_LABEL_CLEARANCE), "label-clearance"),
        (labels().any(|c| c.remove_duplicates.is_some()), "label-duplicates"),
        // And stacking (#3779).
        (labels().any(|c| c.stack), "label-stack"),
        // And smaller sizes (#3898).
        (labels().any(|c| c.min_size.is_some()), "label-shrink"),
        // And overruns (#4442).
        (labels().any(|c| c.overrun.is_some()), "label-overrun"),
        // And labels moved along their lines.
        (labels().any(slides_labels), "label-along-line"),
        // And repel (#4528).
        (labels().any(|c| c.repel.is_some()), "label-repel"),
        // And its `breaks`, whatever it is: a reader with repel alone would save the class without it,
        // and a later one would read the default.
        (labels().any(|c| c.repel.is_some()), "label-repel-breaks"),
        // And a callout line starting at fields (#4558).
        (labels().any(|c| c.callout_from.is_some()), "label-callout-from"),
        // And a priority (#4826).
        (labels().any(ranks_labels), "label-priority"),
        // And how a callout's line is drawn (#4825).
        (labels().any(draws_callouts_anew), "label-callout-line"),
    ]
    .into_iter()
    .filter_map(|(used, name)| used.then_some(name))
    .collect()
}

/// What a walk has read of the documents that saved steps open: what each text required, by depth
/// and then the kind of document and a digest of where it came from (its `text` or its base64
/// `data`, as the step gives it), so one opened by several steps at the same depth is read once,
/// and what is kept is a short key, never the decoded text, which can be a gigabyte. The digest is
/// looked up before anything is decoded. It also counts the bytes read, up to a budget.
struct OpenedReads {
    read: RefCell<HashMap<usize, HashMap<String, Vec<&'static str>>>>,
    bytes: Cell<u64>,
    /// The most bytes of texts a walk reads: [`OPENED_BYTES`], or less in a test.
    budget: u64,
}

impl Default for OpenedReads {
    fn default() -> Self {
        OpenedReads::with_budget(OPENED_BYTES)
    }
}

impl OpenedReads {
    fn with_budget(budget: u64) -> Self {
        OpenedReads { read: RefCell::default(), bytes: Cell::new(0), budget }
    }
}

/// The most bytes of texts a walk reads before a step that opens one requires everything. The same
/// on every computer, since what a project requires is saved in it, and small enough to bound the
/// time a save spends on it (about 4 ms per MB with real structure, so a quarter of a second at the
/// limit). A project opening a larger text is rare, and then an older release refuses it instead of
/// opening it and dropping what it can't see.
const OPENED_BYTES: u64 = 64 << 20;

/// How many documents deep what a saved step opens is read for what it requires.
const MAX_OPENED_DEPTH: usize = 32;

/// What a step opens from its text.
#[derive(Clone, Copy, Debug)]
enum Opened {
    Project,
    Model,
    Task,
    Notebook,
    /// The style file `style.add` takes.
    Styles,
    /// The layer file, one layer or a group, that `layer.addLayerFile` takes.
    LayerFile,
    /// The map file or project that `map.import` takes.
    MapFile,
    /// What `style.import` takes: a layer file, a map file or a project.
    StyleSource,
}

/// What the document in `text`, opened `depth` levels down, requires:
/// - a project, read without repair ([`Project::from_peer_raw`]) so that what loading it would
///   cut still counts;
/// - a model or web tool that `model.import` takes ([`crate::model::check_file`]): what the
///   `model.new` it runs requires for that graph or those steps;
/// - a task that `task.import` reads ([`crate::project::check_format`]): what its steps require;
/// - a notebook whose code cells are commands: what their lines require;
/// - a style file: what a project holding its styles requires ([`style_capabilities`]);
/// - a layer file or a map file: what its header requires ([`layer_file_requires`],
///   [`group_file_requires`], [`map_file_requires`]), or a project's as above, each tried in the
///   order its command tries them.
fn opened_capabilities(kind: Opened, text: &str, depth: usize, reads: &OpenedReads) -> Vec<&'static str> {
    match kind {
        Opened::Project => Project::from_peer_raw(text).map(|project| project.required_capabilities_at(depth, reads)).unwrap_or_default(),
        // The whole file stands for `model.new`'s params: `check_file` refuses one holding both a
        // `graph` and `steps`, so it is read for the one the command would pass.
        Opened::Model => serde_json::from_str::<Value>(text)
            .ok()
            .filter(|file| crate::model::check_file(file).is_ok())
            .map(|file| commands_capabilities_at(std::iter::once(("model.new".to_string(), file)), depth, reads))
            .unwrap_or_default(),
        Opened::Task => crate::project::check_format(text, "task")
            .and_then(|()| serde_json::from_str::<super::Task>(text).map_err(|e| e.to_string()))
            .map(|task| {
                let steps = task.steps.into_iter().filter(|step| read_as_task_step(&step.command));
                commands_capabilities_at(steps.map(|step| (step.command, step.params)), depth, reads)
            })
            .unwrap_or_default(),
        Opened::Notebook => crate::cmd::notebook::parse(text, "Notebook")
            .ok()
            .map(|notebook| notebook_requires(&notebook, depth, reads))
            .unwrap_or_default(),
        Opened::Styles => style_file_items(text).map(|styles| style_capabilities(&styles)).unwrap_or_default(),
        Opened::LayerFile => {
            crate::project::check_format(text, "layer file").ok().and_then(|()| layer_text_requires(text)).unwrap_or_default()
        }
        Opened::MapFile => crate::project::check_format(text, "map file, project or package")
            .map(|()| map_text_requires(text, depth, reads))
            .unwrap_or_default(),
        Opened::StyleSource => crate::project::check_format(text, "layer file, map file or project")
            .map(|()| layer_text_requires(text).unwrap_or_else(|| map_text_requires(text, depth, reads)))
            .unwrap_or_default(),
    }
}

/// What the lines of a notebook's command cells require; a notebook in another language, nothing.
fn notebook_requires(notebook: &crate::cmd::notebook::Notebook, depth: usize, reads: &OpenedReads) -> Vec<&'static str> {
    if notebook.language().is_some() {
        return Vec::new();
    }
    let lines = notebook
        .cells
        .iter()
        .filter(|cell| cell.kind == crate::cmd::notebook::CellKind::Code)
        .flat_map(|cell| cell.source.lines().take(crate::cmd::workflows::MAX_SCRIPT_LINES))
        .filter_map(|line| crate::script_line(line)?.ok());
    commands_capabilities_at(lines, depth, reads)
}

/// The notebook file of `notebook`, for the file `out` describes.
pub(crate) fn notebook_json(notebook: &crate::cmd::notebook::Notebook, out: Output<'_>) -> Result<Vec<u8>, String> {
    pretty_with_needs(notebook_requires(notebook, 0, &OpenedReads::default()), notebook, out)
}

/// The presentation file of `presentation`, for the file `out` describes.
pub(crate) fn presentation_json(presentation: &rustgis_map::presentation::Presentation, out: Output<'_>) -> Result<Vec<u8>, String> {
    let requires = if presentation_uses_text_statistics(presentation) { vec!["layout-text-statistics"] } else { Vec::new() };
    pretty_with_needs(requires, presentation, out)
}

/// `value` with a header listing what it `requires`; without one when that is nothing, as such
/// files were always written.
fn pretty_with_needs<T: Serialize>(requires: Vec<&'static str>, value: &T, out: Output<'_>) -> Result<Vec<u8>, String> {
    if requires.is_empty() { out.json_pretty(value) } else { out.json_pretty(&Item { format: FORMAT, requires, value }) }
}

/// What the layer file in `text` requires, a group's or one layer's; `None` for text that is
/// neither. A damaged group file, which the commands refuse, requires nothing.
fn layer_text_requires(text: &str) -> Option<Vec<&'static str>> {
    if crate::cmd::group_file::holds_group(text) {
        return Some(
            crate::cmd::group_file::groups_and_layers_in(text)
                .map(|(groups, layers)| group_file_requires(&groups, &layers))
                .unwrap_or_default(),
        );
    }
    crate::project::parsed::<Layer>(text, "layer file").ok()?.ok().map(|layer| layer_file_requires(&layer))
}

/// What the map file or else the project in `text` requires, as `map.import` reads them.
fn map_text_requires(text: &str, depth: usize, reads: &OpenedReads) -> Vec<&'static str> {
    match crate::project::parsed::<Map>(text, "map file") {
        Ok(Ok(map)) => map_file_requires(&map),
        // Too large: refused by the command too, so it requires nothing.
        Err(_) => Vec::new(),
        Ok(Err(_)) => opened_capabilities(Opened::Project, text, depth, reads),
    }
}

/// Shared capability walk for command sequences (shortcuts, tasks, opened models/tasks/notebooks).
/// Evaluates one step at a time across predicates so inline documents are decoded at most once
/// within `reads`'s byte budget, and returns capabilities in canonical order without duplicates.
fn commands_capabilities_at<S: AsRef<str>, V: Borrow<Value>>(
    commands: impl IntoIterator<Item = (S, V)>,
    depth: usize,
    reads: &OpenedReads,
) -> Vec<&'static str> {
    let inline = InlineWalkGuard::enter(reads);
    let mut found = vec![false; COMMAND_CAPABILITIES.len()];
    let mut export_order = false;
    let opened = RefCell::new(Vec::new());
    for (id, params) in commands {
        eval_command_step(&mut found, &mut export_order, &opened, reads, &inline, depth, 0, id.as_ref(), params.borrow());
    }
    let mut required: Vec<&'static str> =
        COMMAND_CAPABILITIES.iter().zip(found).filter_map(|(&(name, _), hit)| hit.then_some(name)).collect();
    if export_order && !required.contains(&"table-export-order") {
        required.push("table-export-order");
    }
    merge_opened(&mut required, opened);
    inline.finish(reads, &mut required);
    required
}

/// Cache key in [`OpenedReads`] and precomputed data digest for a command whose only capability
/// predicates inspect inline `data`.
fn inline_data_cache_key<'a>(id: &str, params: &'a Value) -> Option<(String, String, &'a str)> {
    let data = match id {
        "report.existingTemplate" if crate::cmd::ps(params, "layout").is_none() => crate::cmd::ps(params, "data")?,
        "presentation.import" => crate::cmd::ps(params, "data")?,
        _ => return None,
    };
    let digest = rustgis_plugins::package::sha256_hex(data.as_bytes());
    Some((format!("InlineData:{id}:{digest}"), digest, data))
}

/// Evaluates one command step, unwrapping `script.run` lines so each step's inline documents stay
/// decoded across all predicates and are dropped immediately once the step finishes.
#[expect(clippy::too_many_arguments, reason = "internal recursive walker sharing walk state")]
fn eval_command_step(
    found: &mut [bool],
    export_order: &mut bool,
    opened: &RefCell<Vec<&'static str>>,
    reads: &OpenedReads,
    inline: &InlineWalkGuard,
    depth: usize,
    script_depth: usize,
    id: &str,
    params: &Value,
) {
    if id == "script.run" {
        if let Some(script) = params.get("script").and_then(Value::as_str) {
            if script_depth >= MAX_OPENED_DEPTH {
                inline.mark_exhausted();
            } else {
                for line in script.lines().take(crate::cmd::workflows::MAX_SCRIPT_LINES) {
                    if let Some(Ok((line_id, line_params))) = crate::script_line(line) {
                        eval_command_step(found, export_order, opened, reads, inline, depth, script_depth + 1, &line_id, &line_params);
                    }
                }
            }
        }
        return;
    }
    if let Some((cache_key, digest, data)) = inline_data_cache_key(id, params) {
        let cached = reads.read.borrow().get(&depth).and_then(|digests| digests.get(&cache_key)).cloned();
        if let Some(names) = cached {
            for name in names {
                if let Some(idx) = COMMAND_CAPABILITIES.iter().position(|&(cap, _)| cap == name)
                    && let Some(slot) = found.get_mut(idx)
                {
                    *slot = true;
                }
            }
            return;
        }
        inline.set_step_digest(data.as_ptr() as usize, data.len(), digest);
        let mut step_names = Vec::new();
        for (hit, &(name, uses)) in found.iter_mut().zip(COMMAND_CAPABILITIES) {
            if uses(id, params) {
                *hit = true;
                step_names.push(name);
            }
        }
        let exhausted = inline.exhausted();
        inline.sync_and_clear(reads);
        if !exhausted {
            reads.read.borrow_mut().entry(depth).or_default().insert(cache_key, step_names);
        }
        return;
    }
    if let Some(cell) = written_cell(id, params) {
        // Each line parsed once here, not once for each check. A line that writes a cell again is
        // left to `collect_opened_project` below.
        for line in cell.lines().take(crate::cmd::workflows::MAX_SCRIPT_LINES) {
            if let Some(Ok((line_id, line_params))) = crate::script_line(line)
                && written_cell(&line_id, &line_params).is_none()
            {
                eval_command_step(found, export_order, opened, reads, inline, depth, script_depth, &line_id, &line_params);
            }
        }
        for (hit, &(_, uses)) in found.iter_mut().zip(COMMAND_CAPABILITIES) {
            *hit = *hit || uses(id, params);
        }
        collect_opened_project(opened, reads, depth, id, params);
        return;
    }
    for (hit, &(_, uses)) in found.iter_mut().zip(COMMAND_CAPABILITIES) {
        if !*hit && command_uses(&uses, id, params) {
            *hit = true;
        }
    }
    if !*export_order && command_uses(&command_uses_table_export_order, id, params) {
        *export_order = true;
    }
    inline.sync_and_clear(reads);
    command_uses(
        &|id: &str, params: &Value| {
            collect_opened_project(opened, reads, depth, id, params);
            false
        },
        id,
        params,
    );
    inline.sync_remaining_from(reads);
}

/// Decoded inline document cached for the current step inside a capability walk.
struct CachedInline {
    text: Option<Rc<str>>,
    layout: Option<Option<Rc<rustgis_map::layout::Layout>>>,
}

/// Scoped per-walk budget and per-step decode cache for inline `data` documents inspected by
/// capability predicates (`report.existingTemplate`, `layout.import`, `presentation.import`).
struct InlineWalkState {
    budget: u64,
    bytes_spent: u64,
    exhausted: bool,
    /// Precomputed digest for the currently borrowed step's `data` slice (cleared before the step
    /// returns so the address/length pair can never alias a later allocation).
    step_digest: Option<(usize, usize, String)>,
    step_cache: HashMap<String, CachedInline>,
}

impl InlineWalkState {
    fn new(budget: u64) -> Self {
        Self { budget, bytes_spent: 0, exhausted: false, step_digest: None, step_cache: HashMap::new() }
    }
}

thread_local! {
    static INLINE_WALK: RefCell<Option<InlineWalkState>> = const { RefCell::new(None) };
    #[cfg(test)]
    static INLINE_DECODE_COUNT: Cell<usize> = const { Cell::new(0) };
}

/// Installs an [`InlineWalkState`] for the lifetime of a capability walk and restores any enclosing
/// walk state on drop.
struct InlineWalkGuard {
    prev: Option<InlineWalkState>,
    finished: bool,
}

impl InlineWalkGuard {
    fn enter(reads: &OpenedReads) -> Self {
        let remaining = reads.budget.saturating_sub(reads.bytes.get());
        let prev = INLINE_WALK.with(|cell| cell.borrow_mut().replace(InlineWalkState::new(remaining)));
        Self { prev, finished: false }
    }

    fn set_step_digest(&self, ptr: usize, len: usize, digest: String) {
        INLINE_WALK.with(|cell| {
            if let Some(state) = cell.borrow_mut().as_mut() {
                state.step_digest = Some((ptr, len, digest));
            }
        });
    }

    fn sync_and_clear(&self, reads: &OpenedReads) {
        INLINE_WALK.with(|cell| {
            if let Some(state) = cell.borrow_mut().as_mut() {
                reads.bytes.set(reads.bytes.get().saturating_add(state.bytes_spent));
                state.bytes_spent = 0;
                state.step_digest = None;
                state.step_cache.clear();
                state.budget = reads.budget.saturating_sub(reads.bytes.get());
            }
        });
    }

    fn sync_remaining_from(&self, reads: &OpenedReads) {
        INLINE_WALK.with(|cell| {
            if let Some(state) = cell.borrow_mut().as_mut() {
                state.budget = reads.budget.saturating_sub(reads.bytes.get());
            }
        });
    }

    fn mark_exhausted(&self) {
        INLINE_WALK.with(|cell| {
            if let Some(state) = cell.borrow_mut().as_mut() {
                state.exhausted = true;
            }
        });
    }

    fn exhausted(&self) -> bool {
        INLINE_WALK.with(|cell| cell.borrow().as_ref().is_some_and(|state| state.exhausted))
    }

    fn finish(mut self, reads: &OpenedReads, required: &mut Vec<&'static str>) {
        self.finished = true;
        let current = INLINE_WALK.with(|cell| {
            let mut slot = cell.borrow_mut();
            let current = slot.take();
            *slot = self.prev.take();
            current
        });
        if let Some(state) = current {
            reads.bytes.set(reads.bytes.get().saturating_add(state.bytes_spent));
            if state.exhausted {
                for &name in super::CAPABILITIES {
                    if !required.contains(&name) {
                        required.push(name);
                    }
                }
            }
            INLINE_WALK.with(|cell| {
                if let Some(parent) = cell.borrow_mut().as_mut() {
                    parent.budget = reads.budget.saturating_sub(reads.bytes.get());
                    parent.exhausted |= state.exhausted;
                }
            });
        }
    }
}

impl Drop for InlineWalkGuard {
    fn drop(&mut self) {
        if !self.finished {
            INLINE_WALK.with(|cell| {
                *cell.borrow_mut() = self.prev.take();
            });
        }
    }
}

/// Borrowed, owned, or walk-cached inline document text.
enum InlineText<'a> {
    Borrowed(&'a str),
    Owned(String),
    Shared(Rc<str>),
}

impl<'a> InlineText<'a> {
    fn from_cow(cow: Cow<'a, str>) -> Self {
        match cow {
            Cow::Borrowed(s) => Self::Borrowed(s),
            Cow::Owned(s) => Self::Owned(s),
        }
    }
}

impl std::ops::Deref for InlineText<'_> {
    type Target = str;

    fn deref(&self) -> &str {
        match self {
            Self::Borrowed(s) => s,
            Self::Owned(s) => s,
            Self::Shared(s) => s,
        }
    }
}

/// Decodes inline `data` at most once per step within the active walk budget, or borrows `text`.
fn walk_inline_text(params: &Value) -> Option<(Option<String>, InlineText<'_>)> {
    if let Some(data) = crate::cmd::ps(params, "data") {
        let active = INLINE_WALK.with(|cell| cell.borrow().is_some());
        if !active {
            return crate::cmd::items::inline_text(params).ok().flatten().map(|t| (None, InlineText::from_cow(t)));
        }
        let slice_key = (data.as_ptr() as usize, data.len());
        let digest = INLINE_WALK
            .with(|cell| {
                cell.borrow()
                    .as_ref()
                    .and_then(|state| state.step_digest.as_ref())
                    .filter(|(ptr, len, _)| (*ptr, *len) == slice_key)
                    .map(|(_, _, d)| d.clone())
            })
            .unwrap_or_else(|| rustgis_plugins::package::sha256_hex(data.as_bytes()));
        enum Lookup {
            Hit(Option<Rc<str>>),
            Decode { exhausted: bool, remaining: u64 },
        }
        let lookup = INLINE_WALK.with(|cell| {
            let borrow = cell.borrow();
            let Some(state) = borrow.as_ref() else {
                return Lookup::Decode { exhausted: false, remaining: 0 };
            };
            if let Some(entry) = state.step_cache.get(&digest) {
                return Lookup::Hit(entry.text.clone());
            }
            Lookup::Decode { exhausted: state.exhausted, remaining: state.budget.saturating_sub(state.bytes_spent) }
        });
        let (exhausted, remaining) = match lookup {
            Lookup::Hit(text) => return text.map(|rc| (Some(digest), InlineText::Shared(rc))),
            Lookup::Decode { exhausted, remaining } => (exhausted, remaining),
        };
        if exhausted || remaining == 0 || data.trim().len() as u64 > remaining.div_ceil(3).saturating_mul(4) {
            INLINE_WALK.with(|cell| {
                if let Some(state) = cell.borrow_mut().as_mut() {
                    state.exhausted = true;
                    state.step_cache.insert(digest, CachedInline { text: None, layout: None });
                }
            });
            return None;
        }
        #[cfg(test)]
        INLINE_DECODE_COUNT.with(|c| c.set(c.get().saturating_add(1)));
        match crate::cmd::items::inline_text_within_counted(params, remaining, usize::try_from(remaining).unwrap_or(usize::MAX)) {
            Ok(Some((text, inflated_bytes))) => {
                let rc: Rc<str> = Rc::from(text.as_ref());
                let accepted = INLINE_WALK.with(|cell| {
                    let mut borrow = cell.borrow_mut();
                    let Some(state) = borrow.as_mut() else {
                        return true;
                    };
                    state.bytes_spent = state.bytes_spent.saturating_add(inflated_bytes);
                    if state.bytes_spent > state.budget {
                        state.exhausted = true;
                        state.step_cache.insert(digest.clone(), CachedInline { text: None, layout: None });
                        false
                    } else {
                        state.step_cache.insert(digest.clone(), CachedInline { text: Some(Rc::clone(&rc)), layout: None });
                        true
                    }
                });
                accepted.then_some((Some(digest), InlineText::Shared(rc)))
            }
            Ok(None) => {
                INLINE_WALK.with(|cell| {
                    if let Some(state) = cell.borrow_mut().as_mut() {
                        state.step_cache.insert(digest, CachedInline { text: None, layout: None });
                    }
                });
                None
            }
            Err(err) => {
                INLINE_WALK.with(|cell| {
                    if let Some(state) = cell.borrow_mut().as_mut() {
                        if matches!(err, crate::cmd::items::InlineTextError::Budget(_)) {
                            state.exhausted = true;
                        }
                        state.step_cache.insert(digest, CachedInline { text: None, layout: None });
                    }
                });
                None
            }
        }
    } else {
        crate::cmd::items::inline_text(params).ok().flatten().map(|t| (None, InlineText::from_cow(t)))
    }
}

/// Adds to `found` what the document that a step opens from its text requires (#3462, #3476,
/// #3589): the text of `project.openText`, or the `data` else the `text` of `project.fromTemplate`,
/// `model.import`, `task.import`, `notebook.open`, `style.add`, `style.import`,
/// `layer.addLayerFile` and `map.import`, as those commands read it
/// ([`opened_capabilities`]), and so on down the documents its own steps open, `script.run` lines
/// included. Text that isn't what the command reads requires nothing.
///
/// Two limits keep the walk small: [`MAX_OPENED_DEPTH`] levels, and a budget of bytes
/// ([`OpenedReads::budget`]) in all the texts read. A `text` that holds a project escapes it, so
/// only so much nests; a `data` template (base64, a zip) doesn't get longer. Past either limit a
/// step that opens a text requires every capability a release knows, so an older one refuses it
/// instead of dropping what it can't see, and the text isn't decoded; so does a `data` template
/// that can't be decoded, as what a computer's limits say of it can't change what a project
/// requires.
///
/// It also adds every capability for a `task.new` or `task.addStep` that creates task steps two
/// levels down ([`creates_steps_two_levels_down`]), and for a notebook cell whose lines write
/// another ([`writes_cells_two_levels_down`]), which no walk reads.
///
/// Returns nothing: it is called from a walk over saved commands ([`command_uses`], a script's
/// lines, a model's graph) as `|id, params| { collect_opened_project(..); false }`, so that the
/// walk visits every command. It has no Cancel check: a walk parses at most [`OPENED_BYTES`] of
/// opened texts (about a quarter of a second at the limit for a project's structure), on each save
/// that calls it. A map or style file's text is tried as each kind its command takes before it is
/// read as a project, up to a third longer than a project's. A notebook full of command lines
/// costs more, as every check is asked of every line: 19 MB of them took 1.5 s in an unoptimized
/// build (a project holding the same cells, 10 s).
fn collect_opened_project(found: &RefCell<Vec<&'static str>>, reads: &OpenedReads, depth: usize, id: &str, params: &Value) {
    // What the step opens, as the command reads it: `project.openText` its `text` only, whatever
    // else the step holds; the others their `data` before their `text`.
    let data_else_text = || match crate::cmd::ps(params, "data") {
        Some(data) => ("data", Some(data)),
        None => ("text", crate::cmd::ps(params, "text")),
    };
    let (kind, (tag, source)) = match id {
        "project.openText" => (Opened::Project, ("text", crate::cmd::ps(params, "text"))),
        "project.fromTemplate" => (Opened::Project, data_else_text()),
        "model.import" => (Opened::Model, data_else_text()),
        "task.import" => (Opened::Task, data_else_text()),
        "notebook.open" => (Opened::Notebook, data_else_text()),
        "style.add" => (Opened::Styles, data_else_text()),
        "style.import" => (Opened::StyleSource, data_else_text()),
        "layer.addLayerFile" => (Opened::LayerFile, data_else_text()),
        "map.import" => (Opened::MapFile, data_else_text()),
        "task.new" | "task.addStep" | "notebook.addCell" | "notebook.editCell" => {
            if creates_steps_two_levels_down(id, params) || writes_cells_two_levels_down(id, params) {
                let mut found = found.borrow_mut();
                for &name in super::CAPABILITIES {
                    if !found.contains(&name) {
                        found.push(name);
                    }
                }
            }
            return;
        }
        "script.run" => {
            if let Some(script) = params.get("script").and_then(Value::as_str) {
                script_uses(script, |id, params| {
                    collect_opened_project(found, reads, depth, id, params);
                    false
                });
            }
            return;
        }
        _ => return,
    };
    let Some(source) = source else { return };
    // A source longer than the whole budget (as base64, a third more rounded up for padding on a
    // `data`) is known to require everything, and isn't hashed.
    let longest = if tag == "data" { reads.budget.div_ceil(3).saturating_mul(4) } else { reads.budget };
    let names: Vec<&'static str> = if depth >= MAX_OPENED_DEPTH || source.len() as u64 > longest {
        super::CAPABILITIES.to_vec()
    } else {
        // The same text is another document to another command, so the kind is part of the key.
        let digest = format!("{kind:?}:{tag}:{}", rustgis_plugins::package::sha256_hex(source.as_bytes()));
        // Asked before `found` is borrowed: the project's own walk never touches this cell.
        let cached = reads.read.borrow().get(&depth).and_then(|digests| digests.get(&digest)).cloned();
        cached.unwrap_or_else(|| {
            let budget = reads.budget;
            let remaining = budget.saturating_sub(reads.bytes.get());
            let spent = remaining == 0;
            // A template that can't be decoded (too large for the remaining budget, not base64, a
            // zip this build refuses) is not told apart by what the computer would say: it requires
            // everything, as past the budget. What a project requires can't depend on the computer.
            let decoded = if spent {
                None
            } else if tag == "data" {
                crate::cmd::items::inline_text_within_counted(params, remaining, usize::try_from(remaining).unwrap_or(usize::MAX))
                    .ok()
                    .flatten()
            } else {
                Some((Cow::Borrowed(source), source.len() as u64))
            };
            let undecoded = !spent && tag == "data" && decoded.is_none();
            let bytes = reads.bytes.get().saturating_add(decoded.as_ref().map_or(0, |(_, len)| *len));
            reads.bytes.set(bytes);
            let names = if spent || undecoded || bytes > budget {
                super::CAPABILITIES.to_vec()
            } else {
                decoded.map(|(text, _)| opened_capabilities(kind, &text, depth + 1, reads)).unwrap_or_default()
            };
            reads.read.borrow_mut().entry(depth).or_default().insert(digest, names.clone());
            names
        })
    };
    let mut found = found.borrow_mut();
    for name in names {
        if !found.contains(&name) {
            found.push(name);
        }
    }
}

/// `opened`, a walk's findings ([`collect_opened_project`]), added to `required` after what it has.
fn merge_opened(required: &mut Vec<&'static str>, opened: RefCell<Vec<&'static str>>) {
    for name in opened.into_inner() {
        if !required.contains(&name) {
            required.push(name);
        }
    }
}

type CommandCheck = fn(&str, &Value) -> bool;
const COMMAND_CAPABILITIES: &[(&str, CommandCheck)] = &[
    ("ascii-grid-crs", command_uses_ascii_crs),
    ("geotiff-crs", command_gives_geotiff_crs),
    ("slope-percent", command_uses_percent_slope),
    ("terrain-method", command_uses_terrain_method),
    ("terrain-edges", command_uses_terrain_edges),
    ("layer-credit", command_sets_layer_credit),
    ("grads-grid", command_picks_grads_grid),
    ("add-data-credit", command_adds_with_credit),
    (super::ATTENTION_EXCLUSIONS, command_uses_attention_exclusions),
    ("tabulate-intersection-unit", command_uses_tabulate_unit),
    ("tabulate-intersection-empty-zones", command_uses_tabulate_empty_zones),
    ("layout-element-background", command_uses_element_background),
    ("picture-markers", command_uses_picture_marker),
    ("svg-markers", command_uses_svg_marker),
    ("graticule-mgrs", command_draws_mgrs_graticule),
    ("graticule-on-top", command_puts_graticule_on_top),
    ("graticule-color", command_colors_graticule),
    ("snapping-modes", command_sets_snapping_modes),
    ("layout-element-ink", command_uses_element_ink),
    ("layout-element-wrap", command_uses_element_wrap),
    ("layout-text-block", command_uses_text_block),
    ("layout-text-justify", command_justifies_text),
    ("layout-text-polygon", command_flows_text),
    ("layout-text-markup", command_marks_text),
    ("layout-text-markup-size", command_sizes_text_parts),
    ("layout-text-literal", command_keeps_text_literal),
    ("layout-curved-lines", command_curves_line),
    ("layout-chart-data", command_uses_chart_data),
    ("layout-chart-look", command_uses_chart_look),
    ("layout-chart-classes", command_uses_chart_classes),
    ("layout-chart-stack", command_uses_chart_stack),
    ("layout-chart-facing", command_uses_chart_facing),
    ("layout-chart-outline", command_uses_chart_outline),
    ("layout-chart-treemap", command_uses_chart_treemap),
    ("layout-chart-percent", command_uses_chart_percent),
    ("layout-chart-range", command_uses_chart_range),
    ("layout-table-look", command_uses_table_look),
    ("layout-table-rows", command_uses_table_rows),
    ("layout-table-in-frame", command_uses_table_in_frame),
    ("layout-colorbar-labels", command_uses_colorbar_labels),
    ("layout-north-arrow-font", command_uses_north_arrow_font),
    ("layout-scale-bar-font", command_uses_scale_bar_font),
    ("layout-scale-bar-halo", command_uses_scale_bar_halo),
    ("layout-scale-bar-division-value", command_uses_scale_bar_division_value),
    ("layout-north-arrow-halo", command_uses_north_arrow_halo),
    ("layout-north-arrow-svg", command_uses_north_arrow_svg),
    ("layout-text-halo", command_uses_text_halo),
    ("layout-text-outline", command_uses_text_outline),
    ("layout-text-hatch", command_uses_text_hatch),
    ("layout-legend-halo", command_uses_legend_halo),
    ("layout-element-rotation", command_uses_element_rotation),
    ("layout-grid-halo", command_uses_grid_halo),
    ("layout-grid-labels-outside", command_puts_grid_labels_outside),
    ("layout-grid-step-y", command_gives_grid_step_y),
    ("layout-multi-grid", command_gives_grid_index),
    ("blank-paper", command_uses_blank_paper),
    ("blank-paper-white", command_uses_white_blank_paper),
    ("layout-frame-border", command_uses_frame_border),
    ("layout-section", command_uses_section),
    ("layout-profile", command_uses_profile),
    ("layout-section-line", command_uses_section_line),
    ("layout-profile-fills", command_uses_profile_fills),
    ("layout-section-scale", command_uses_section_scale),
    ("layout-section-points", command_uses_section_points),
    ("layout-profile-highlight", command_uses_profile_highlight),
    ("layout-bivariate", command_uses_bivariate),
    ("layout-bivariate-shares", command_uses_bivariate_shares),
    ("layout-text-size", command_uses_text_size),
    ("layout-legend-fit", command_uses_legend_fit),
    ("layout-legend-class-labels", command_uses_legend_class_labels),
    ("layout-legend-hidden-classes", command_uses_legend_hidden_classes),
    ("layout-legend-headings", command_uses_legend_headings),
    ("layout-legend-class-titles", command_uses_legend_class_titles),
    ("layout-legend-class-texts", command_uses_legend_class_texts),
    ("layout-legend-class-fields", command_uses_legend_class_fields),
    ("layout-legend-patches", command_uses_legend_patches),
    ("layout-legend-counts", command_uses_legend_counts),
    ("layout-legend-subtitle", command_uses_legend_subtitle),
    ("layout-legend-patch-size", command_uses_legend_patch_size),
    ("layout-legend-patch-shape", command_uses_legend_patch_shape),
    ("layout-legend-line-patch", command_uses_legend_line_patch),
    ("layout-legend-scaling", command_uses_legend_scaling),
    ("layout-legend-wrap", command_uses_legend_wrap),
    ("layout-legend-font", command_uses_legend_font),
    ("layout-legend-level-style", command_uses_legend_level_style),
    ("layout-legend-level-size", command_uses_legend_level_size),
    ("layout-legend-nested-sizes", command_uses_legend_nested_sizes),
    ("layout-extent-indicators", command_uses_extent_indicators),
    ("layout-extent-numbers", command_numbers_extents),
    ("layout-map-graticule", command_hides_graticule),
    ("layout-frame-theme", command_themes_frames),
    ("layout-extent-fill", command_fills_extents),
    ("layout-frame-layer-shape", command_shapes_frames_by_layer),
    ("layout-frame-shape-buffer", command_buffers_frame_shapes),
    ("layout-frame-shape-selected", command_shapes_frames_by_selection),
    ("layout-legend-order", command_uses_legend_order),
    ("layout-legend-column-breaks", command_uses_legend_column_breaks),
    ("layout-legend-one-row", command_uses_legend_one_row),
    ("layout-picture-source", command_uses_picture_source),
    (super::DBF_ENCODING, command_uses_dbf_encoding),
    (super::FIELD_TIME_ZONE, command_sets_field_time_zone),
    (super::LIDAR_CRS_OVERRIDE, command_uses_lidar_crs_override),
    (super::PARQUET_COLUMNS, command_uses_parquet_columns),
    (super::PARQUET_CRS_OVERRIDE, command_uses_parquet_crs_override),
    (super::PARQUET_GEOMETRY_COLUMN, command_uses_parquet_geometry_column),
    ("layout-scale-bar-details", command_uses_scale_bar_details),
    ("dggs-system", command_uses_dggs_system),
    ("raster-pmtiles-format", command_uses_raster_pmtiles_format),
    (MODEL_LAYER_LISTS, command_needs_layer_lists),
    ("label-weight", command_weighs_labels),
    ("label-obstacles", command_sets_obstacles),
    (super::HEAT_MAP, command_draws_heat_map),
    (super::POINT_CLUSTERS, command_draws_clusters),
    (super::FEATURES_MERGED, command_merges_features),
    (super::POLYGONS_INVERTED, command_inverts_polygons),
    (super::UNIQUE_HEADING, command_heads_classes),
    (super::GRADUATED_NORMALIZATION, command_normalizes_classes),
    (super::POINT_DISPLACEMENT, command_displaces),
    (super::DISPLACEMENT_CENTRE_OUTLINE, command_outlines_centre),
    ("label-clearance", command_clears_labels),
    ("label-duplicates", command_removes_duplicate_labels),
    ("label-stack", command_stacks_labels),
    ("label-shrink", command_shrinks_labels),
    ("label-overrun", command_overruns_labels),
    ("label-along-line", command_moves_labels_along),
    ("label-repel", command_repels_labels),
    ("label-repel-breaks", command_repels_labels),
    ("label-priority", command_ranks_labels),
    ("label-callout-line", command_underlines_labels),
    ("layer-raster-mask", command_masks_by_raster),
    ("layer-shadow", command_casts_shadow),
    (super::FILL_LEVELS, command_sets_fill_levels),
    (super::LINE_ARROWS, command_draws_arrows),
    (super::LINE_GRADIENTS, command_fades_lines),
    (super::LINE_GRADIENT_EXPRESSIONS, command_fades_by_expression),
    (super::SIZE_LEGEND_VALUES, command_chooses_legend_values),
    ("layer-glow", command_casts_glow),
    ("layer-joins", command_joins),
    (super::MAP_THEMES, command_uses_themes),
    ("layer-tone", command_sets_tone),
    ("layer-tone-mask", command_masks_tone),
    ("tile-resampling", command_resamples_tiles),
    ("tile-source-style", command_styles_tiles),
    ("pmtiles-flavour", command_chooses_flavour),
    ("raster-mosaic-operator", command_settles_overlaps),
    ("tile-mask", command_masks_tiles),
    ("earth-engine-source", command_computes_in_earth_engine),
    ("earth-engine-composite", command_composites_in_earth_engine),
    ("raster-scaled", command_scales_tiles),
    ("scan-exif", command_imports_jpeg),
    ("scan-fit", command_keeps_scan_fit),
    ("scan-turn", command_turns_scan),
    ("tile-style-file", command_adds_style_file),
    ("layout-page-color", command_colours_the_page),
    ("layout-day-first-date", command_dates_day_first),
    ("layout-publication-language", command_writes_publication_language),
    ("layout-publication-scale", command_gives_publication_scale),
    ("layout-publication-locator-map", command_gives_publication_locator_map),
    ("layout-text-statistics", command_uses_text_statistics),
    ("layout-publication-parts", command_sets_publication_parts),
    ("layout-publication-legend", command_sets_publication_legend),
    ("shaded-relief-shadow-softness", command_sets_shadow_softness),
    ("shaded-relief-aerial", command_sets_aerial),
    ("shaded-relief-terrain-type", command_sets_terrain_type),
    ("shaded-relief-generalize", command_sets_generalize),
    ("shaded-relief-flats", command_sets_flats),
    ("shaded-relief-light-color", command_colours_light),
    ("raster-tone-curve", command_sets_tone_curve),
    ("shaded-relief-adapt", command_sets_adapt),
    ("shaded-relief-z-scaling", command_sets_z_adjust),
    ("shaded-relief-tones", command_sets_tones),
    ("raster-relief-preset", command_uses_relief_preset),
    ("shaded-relief-texture", command_sets_texture),
    ("shaded-relief-rock-hachures", command_sets_rock_hachures),
    (super::RASTER_COLOR_STOPS, command_sets_color_stops),
    ("layout-publication-crs", command_gives_publication_crs),
    ("layout-element-anchor", command_anchors_element),
    ("raster-classify-manual", command_classes_raster_by_hand),
    ("layout-element-shadow", command_shadows_element),
    ("layout-ellipse-shadow", command_shadows_ellipse),
    (super::FRAME_PICTURE_TEXT_SHADOW, command_shadows_frame_picture_text),
    (super::TABLE_DEFINITION_QUERY, command_sets_table_definition_query),
    ("layout-picture-clip", command_clips_picture),
    (super::BLEND_ADD, command_blends_additively),
    (super::FEATURE_BLEND, command_blends_features),
    (super::BLEND_TONES, command_blends_tones),
    (super::SELECT_TABLE, command_selects_in_a_table),
    (super::DELETE_TABLE_ROWS, command_deletes_table_rows),
];

/// A saved `edit.delete` given a standalone table via `"table"` (#3594): 0.7 to 0.9 ignore its
/// parameters and delete every layer's selected features instead (#6501).
fn command_deletes_table_rows(id: &str, params: &Value) -> bool {
    match id {
        "edit.delete" => params.get("table").is_some_and(|t| !t.is_null()),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_deletes_table_rows)),
        _ => false,
    }
}

/// A saved `select.byAttributes` given a standalone table via `"table"` (#4254): an older reader
/// ignores `"table"` and selects in a layer instead (#4602). A `"layer"` that names a table isn't
/// counted: a saved command can't tell the two apart, and an older reader refuses that name.
fn command_selects_in_a_table(id: &str, params: &Value) -> bool {
    match id {
        "select.byAttributes" => params.get("table").is_some_and(|t| !t.is_null()),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_selects_in_a_table)),
        _ => false,
    }
}

/// A saved `layer.definitionQuery` targeting a standalone table via `"table"` (#4075): an older
/// reader ignores `"table"` and applies the query to the active layer instead.
fn command_sets_table_definition_query(id: &str, params: &Value) -> bool {
    match id {
        "layer.definitionQuery" => params.get("table").is_some_and(|t| !t.is_null()),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_sets_table_definition_query)),
        _ => false,
    }
}

/// An older reader ignores an ASCII import's explicit system. An extensionless/unknown URL can
/// serve an ASCII grid, so a saved URL import with a CRS needs support unless its format is known.
fn command_uses_ascii_crs(id: &str, params: &Value) -> bool {
    if id == "script.run" {
        return params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_ascii_crs));
    }
    if !params.get("crs").and_then(Value::as_str).is_some_and(|c| !c.trim().is_empty()) {
        return false;
    }
    let key = match id {
        "layer.addData" => "path",
        "layer.addDataBytes" | "layer.addDataText" => "fileName",
        "layer.addUrl" | "layer.addDownload" => "url",
        _ => return false,
    };
    // A plain download without an address is read as `layer.addDownload` reads it: named "data",
    // whose contents are sniffed, so it may be an ASCII grid.
    let raw = match (id, params.get(key).and_then(Value::as_str)) {
        (_, Some(raw)) => raw,
        ("layer.addDownload", None) => "data",
        _ => return false,
    };
    // Uploaded names are trimmed to their leaf by the importer; replay must use the same name.
    let name = if matches!(id, "layer.addDataBytes" | "layer.addDataText") { crate::cmd::raster::bytes_file_name(raw) } else { Some(raw) };
    let Some(name) = name else { return false };
    if matches!(id, "layer.addUrl" | "layer.addDownload") {
        crate::cmd::layer::url_may_be_ascii(name)
    } else {
        rustgis_data::raster::is_ascii_name(name)
    }
}

/// An older reader would replay a JPEG scan or a ground overlay in file
/// order. Check names without opening linked files or decoding task payloads.
fn command_imports_jpeg(id: &str, params: &Value) -> bool {
    use crate::cmd::ps;
    // Only uploads have fixed contents. Never open a path or fetch a URL
    // while saving a task. At replay the decoder checks the bytes, so a
    // linked PNG may be a JPEG and a linked KML may be a KMZ.
    let may_start_with =
        |prefix: &str| id != "layer.addDataBytes" || ps(params, "data").is_some_and(|d| d.trim_start().starts_with(prefix));
    let picture = |name: &str| {
        let lower = name.to_ascii_lowercase();
        if rustgis_data::photo::is_photo_name(name) || lower.ends_with(".png") {
            return may_start_with("/9j/"); // FF D8 FF, base64
        }
        // Picking a vector layer excludes ground overlays. A plain KML
        // upload has no neighbouring pictures. A KMZ can supply its own.
        if ps(params, "layer").is_some_and(|l| !l.trim().is_empty()) {
            return false;
        }
        lower.ends_with(".kmz") || (lower.ends_with(".kml") && may_start_with("UEsD")) // PK 03, base64
    };
    match id {
        "script.run" => ps(params, "script").is_some_and(|s| script_uses(s, command_imports_jpeg)),
        "layer.addData" => ps(params, "path").is_some_and(picture),
        "layer.addDataBytes" => ps(params, "fileName").and_then(crate::cmd::raster::bytes_file_name).is_some_and(picture),
        "layer.addUrl" | "layer.addDownload" => {
            ps(params, "url").and_then(|url| crate::cmd::layer::url_file_name(url.trim(), &[]).ok()).is_some_and(|name| picture(&name))
        }
        _ => false,
    }
}

/// A saved import that gives a GeoTIFF its system (#4500): an older reader ignores it and refuses
/// a file whose own system can't place it. A scan has no system to give.
fn command_gives_geotiff_crs(id: &str, params: &Value) -> bool {
    if id == "script.run" {
        return params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_gives_geotiff_crs));
    }
    if !params.get("crs").and_then(Value::as_str).is_some_and(|c| !c.trim().is_empty())
        || crate::cmd::raster::as_scan(params).unwrap_or(false)
    {
        return false;
    }
    let raw = match id {
        "layer.addData" => params.get("path"),
        "layer.addDataBytes" => params.get("fileName"),
        "layer.addUrl" | "layer.addDownload" => params.get("url"),
        _ => None,
    };
    // A plain download without an address is read as `layer.addDownload` reads it: named "data",
    // whose contents are sniffed, so it may be a TIFF.
    let raw = match (id, raw.and_then(Value::as_str)) {
        (_, Some(raw)) => raw,
        ("layer.addDownload", None) => "data",
        _ => return false,
    };
    match id {
        // An address whose name doesn't say its format may serve a TIFF (named by its contents).
        "layer.addUrl" | "layer.addDownload" => crate::cmd::layer::url_may_be_tiff(raw),
        "layer.addDataBytes" => crate::cmd::raster::bytes_file_name(raw).is_some_and(rustgis_data::raster::is_tiff_name),
        _ => rustgis_data::raster::is_tiff_name(raw),
    }
}

/// A saved `raster.symbology` that colours a Shaded Relief's light (#3772): an older reader runs it
/// without the keys, saying nothing, so the light would be white. Read as the command reads it:
/// `null` asks for white, which an older reader draws, a colour it refuses is never saved, and
/// another renderer reads none. A recorded `raster.reliefPreset` step's settings are read the same way.
fn command_colours_light(id: &str, params: &Value) -> bool {
    match id {
        "raster.symbology" => {
            crate::cmd::raster::symbology_is_relief(params)
                && ["sunColor", "shadowColor"].iter().any(|k| crate::cmd::raster::relief_light_color(params, k).is_ok_and(|c| c.is_some()))
        }
        // A recorded preset step holds the preset's settings, which carry the light colours too.
        "raster.reliefPreset" => params.get("settings").is_some_and(|settings| {
            ["sunColor", "shadowColor"].iter().any(|k| crate::cmd::raster::relief_light_color(settings, k).is_ok_and(|c| c.is_some()))
        }),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_colours_light)),
        _ => false,
    }
}

/// A saved `attention.exclude`, `attention.include`, `attention.exclusions`, or
/// `attention.features` with `"excluded": true`: an older reader has no such command or ignores
/// `"excluded"`, so tasks or scripts holding them require `attention-exclusions`.
fn command_uses_attention_exclusions(id: &str, params: &Value) -> bool {
    match id {
        "attention.exclude" | "attention.include" | "attention.exclusions" => true,
        "attention.features" => params.get("excluded").and_then(Value::as_bool) == Some(true),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_attention_exclusions)),
        _ => false,
    }
}

/// A saved `raster.curve` or `raster.saveCurve` step (#3148), whatever it sets: an older reader has
/// no such command, so the step would fail where it runs.
fn command_sets_tone_curve(id: &str, params: &Value) -> bool {
    match id {
        "raster.curve" | "raster.saveCurve" => true,
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_sets_tone_curve)),
        _ => false,
    }
}

/// A saved `raster.symbology` that adapts a Shaded Relief's light to the landforms (#3149): an older
/// reader runs it without the key, saying nothing, so ridges along the light would vanish. Read as
/// the command reads it (its type, and a numeric string is its number): `null` and 0 ask for one
/// light, which an older reader draws, a turn it refuses is never saved, and another renderer reads
/// none. A recorded `raster.reliefPreset` step's settings are read the same way.
fn command_sets_adapt(id: &str, params: &Value) -> bool {
    match id {
        "raster.symbology" => {
            crate::cmd::raster::symbology_is_relief(params)
                && crate::cmd::f(params, "adapt").is_some_and(|v| crate::cmd::raster::relief_adapt(Some(v)).is_ok_and(|a| a > 0.0))
        }
        // A recorded preset step holds the preset's settings, which carry the adapted light too.
        "raster.reliefPreset" => params
            .get("settings")
            .and_then(|s| crate::cmd::f(s, "adapt"))
            .is_some_and(|v| crate::cmd::raster::relief_adapt(Some(v)).is_ok_and(|a| a > 0.0)),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_sets_adapt)),
        _ => false,
    }
}

/// A saved `raster.symbology` that adjusts a Shaded Relief's Z factor to the scale (#4000): an
/// older reader runs it without the key, saying nothing, so the relief would flatten as the map
/// zooms out. Read as the command reads it (`"zScaling": "adjusted"`, in any case); `null`, `"none"`
/// and a refused value ask for none, which an older reader draws. A recorded `raster.reliefPreset`
/// step's settings are read the same way.
fn command_sets_z_adjust(id: &str, params: &Value) -> bool {
    let adjusted = |p: &Value| p.get("zScaling").and_then(Value::as_str).is_some_and(|t| t.trim().eq_ignore_ascii_case("adjusted"));
    match id {
        "raster.symbology" => crate::cmd::raster::symbology_is_relief(params) && adjusted(params),
        "raster.reliefPreset" => params.get("settings").is_some_and(adjusted),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_sets_z_adjust)),
        _ => false,
    }
}

/// A saved `raster.symbology` that gives a Shaded Relief tones (#3997): an older reader runs it
/// without the key, saying nothing, so the relief would be drawn in a ramp or white light. Read as
/// the command reads it: an object of colours asks for tones, while `null`, `false`, a refused
/// value and another renderer ask for none. A recorded `raster.reliefPreset` step's settings are
/// read the same way.
fn command_sets_tones(id: &str, params: &Value) -> bool {
    let tones = |p: &Value| crate::cmd::raster::relief_tones(p, None).is_ok_and(|t| t.is_some());
    match id {
        "raster.symbology" => crate::cmd::raster::symbology_is_relief(params) && tones(params),
        // A preset passes over a tone's key this version doesn't know and applies the rest, so
        // any object of tones asks for them, as the preset reads it.
        "raster.reliefPreset" => params.get("settings").and_then(|s| s.get("tones")).is_some_and(Value::is_object),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_sets_tones)),
        _ => false,
    }
}

/// A saved `raster.reliefPreset` or `raster.saveReliefPreset` step (#3150), whatever it names: an
/// older reader has no such command, so the step would fail where it runs.
fn command_uses_relief_preset(id: &str, params: &Value) -> bool {
    match id {
        "raster.reliefPreset" | "raster.saveReliefPreset" => true,
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_relief_preset)),
        _ => false,
    }
}

/// A saved `raster.symbology` that classes a raster by bounds typed by hand (#4074): an older reader
/// refuses `"method": "manual"`, and runs `"breaks"` alone as five Natural Breaks classes, with at
/// most an "ignores 'breaks'" notice. Read as the command reads them (`breaks` alone mean manual);
/// another renderer reads none.
fn command_classes_raster_by_hand(id: &str, params: &Value) -> bool {
    match id {
        "raster.symbology" => {
            crate::cmd::raster::symbology_kind(params) == "classify"
                && crate::cmd::layer::class_method(params, true).is_ok_and(|(m, _)| m == rustgis_map::ClassMethod::Manual)
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_classes_raster_by_hand)),
        _ => false,
    }
}

/// A saved `raster.symbology` that sets a Shaded Relief's detail on flat ground (#3143): an older
/// reader runs it without the key, saying nothing, so flat ground would be drawn even. Read as the
/// command reads it, with its parser (an object's missing amount is the default's, 1): `false`,
/// `null` and an amount of 0 ask for none, and another renderer reads no flats. The current
/// setting isn't known here, so an object is read against none.
fn command_sets_flats(id: &str, params: &Value) -> bool {
    match id {
        "raster.symbology" => {
            crate::cmd::raster::symbology_is_relief(params)
                && params.get("flats").is_some_and(|v| matches!(crate::cmd::raster::relief_flats(v, None), Ok(Some(_))))
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_sets_flats)),
        _ => false,
    }
}

/// A saved `layout.publication` that leaves out or sets up its grid, scale bar or north arrow
/// (#3094): an older reader ignores `grid` and `scaleBar`, making the default sheet, and refuses
/// any `northArrow` object. `null`, and a grid or scale bar object giving nothing, ask for the
/// default.
fn command_sets_publication_parts(id: &str, params: &Value) -> bool {
    let sets = |v: &Value| v.as_object().is_none_or(|o| o.values().any(|v| !v.is_null()));
    match id {
        "layout.publication" => {
            ["grid", "scaleBar"].into_iter().any(|k| params.get(k).is_some_and(|v| !v.is_null() && sets(v)))
                || params.get("northArrow").is_some_and(Value::is_object)
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_sets_publication_parts)),
        _ => false,
    }
}

/// A saved `layout.publication` that leaves out or sets up its legend (#3095): an older reader
/// ignores `legend`, making the default one. `null` and an object giving nothing (each key
/// `null`, a blank title or an empty list) ask for that default, so they require nothing.
fn command_sets_publication_legend(id: &str, params: &Value) -> bool {
    let nothing = |v: &Value| v.is_null() || v.as_str().is_some_and(|t| t.trim().is_empty()) || v.as_array().is_some_and(Vec::is_empty);
    match id {
        "layout.publication" => {
            params.get("legend").is_some_and(|v| !v.is_null() && v.as_object().is_none_or(|o| !o.values().all(nothing)))
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_sets_publication_legend)),
        _ => false,
    }
}

/// A saved `layout.publication` that gives its extent in the map's system (`crs`, #3322): an older
/// reader ignores `crs` and reads the extent as degrees.
fn command_gives_publication_crs(id: &str, params: &Value) -> bool {
    match id {
        "layout.publication" => params.get("crs").is_some_and(|v| !v.is_null()),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_gives_publication_crs)),
        _ => false,
    }
}

/// A saved `raster.symbology` that sets a Shaded Relief's shadow softness (#3144): an older reader
/// runs it without the key, saying nothing, so the shadows would be traced at the default disc.
/// Read as the command reads it (its type, and a numeric string is its number): `null` and the
/// default, which the command keeps as none, ask for that disc; another renderer reads no softness.
fn command_sets_shadow_softness(id: &str, params: &Value) -> bool {
    match id {
        "raster.symbology" => {
            crate::cmd::raster::symbology_is_relief(params)
                && crate::cmd::f(params, "shadowSoftness").is_some_and(|v| v != rustgis_map::shadow::SOFT_EDGE)
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_sets_shadow_softness)),
        _ => false,
    }
}

/// A saved `raster.symbology` that sets a Shaded Relief's texture (#3146): an older reader runs it
/// without the key, saying nothing, so the relief would be drawn without its texture. Read as the
/// command reads it (its type, and a numeric string is its number): `null` and 0 ask for none, which
/// an older reader draws, and a value outside 0 to 1 is refused, so never saved; another renderer
/// reads no texture.
fn command_sets_texture(id: &str, params: &Value) -> bool {
    match id {
        "raster.symbology" => {
            crate::cmd::raster::symbology_is_relief(params) && crate::cmd::f(params, "texture").is_some_and(|v| v > 0.0 && v <= 1.0)
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_sets_texture)),
        _ => false,
    }
}

/// A saved `raster.symbology` that colours a raster at fixed values (#4002), or steps such colours:
/// an older reader runs it without the keys, saying nothing, so the raster would be drawn in a ramp
/// spread over its stretch. Read with the command's own parser, as a recorded `raster.reliefPreset`
/// step's settings are; `null` and refused values are the ramp an older reader draws.
fn command_sets_color_stops(id: &str, params: &Value) -> bool {
    let sets = |p: &Value| matches!(crate::cmd::raster::color_stops(p, None), Ok(Some(_)));
    match id {
        "raster.symbology" => {
            let takes = crate::cmd::raster::symbology_is_relief(params) || crate::cmd::raster::symbology_kind(params) == "stretch";
            takes && (sets(params) || (params.get("stops").is_none() && params.get("stepped") == Some(&Value::Bool(true))))
        }
        "raster.reliefPreset" => params.get("settings").is_some_and(sets),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_sets_color_stops)),
        _ => false,
    }
}

/// A saved `raster.symbology` that sets a Shaded Relief's rock hachures (#5195): an older reader
/// runs it without the key, saying nothing, so the relief would be drawn without its strokes. Read
/// as the command reads it, with its parser; a recorded `raster.reliefPreset` step's settings are
/// read likewise, their object's unknown keys left out as the preset leaves them.
fn command_sets_rock_hachures(id: &str, params: &Value) -> bool {
    match id {
        "raster.symbology" => {
            crate::cmd::raster::symbology_is_relief(params)
                && params.get("rockHachures").is_some_and(|v| matches!(crate::cmd::raster::relief_hachures(v, None), Ok(Some(_))))
        }
        "raster.reliefPreset" => params.get("settings").and_then(|s| s.get("rockHachures")).is_some_and(Value::is_object),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_sets_rock_hachures)),
        _ => false,
    }
}

/// A saved `raster.symbology` that sets a Shaded Relief's aerial perspective (#3141): an older reader
/// runs it without the key, saying nothing, so the low ground would be drawn without its haze.
/// Read as the command reads it (its type, and a numeric string is its number): `null` and 0 ask
/// for none, which an older reader draws; another renderer reads no aerial perspective.
fn command_sets_aerial(id: &str, params: &Value) -> bool {
    match id {
        "raster.symbology" => crate::cmd::raster::symbology_is_relief(params) && crate::cmd::f(params, "aerial").is_some_and(|v| v != 0.0),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_sets_aerial)),
        _ => false,
    }
}

/// A saved `raster.symbology` that sets a Shaded Relief's terrain type (#3142): an older reader runs
/// it without the key, saying nothing, so the relief would be lit from its unshaped slopes. Read as
/// the command reads it (its type, and a numeric string is its number): `null` and 0 light as an
/// older reader does; another renderer reads no terrain type.
fn command_sets_terrain_type(id: &str, params: &Value) -> bool {
    match id {
        "raster.symbology" => crate::cmd::raster::symbology_is_relief(params) && crate::cmd::f(params, "terrain").is_some_and(|v| v != 0.0),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_sets_terrain_type)),
        _ => false,
    }
}

/// A saved `raster.symbology` that generalises a Shaded Relief (#3145): an older reader runs it
/// without the key, saying nothing, so every landform would be lit. Read as the command reads it
/// (its type, and a numeric string is its number): `null` and 0 ask for none, which an older
/// reader draws, a size it refuses is never saved, and another renderer reads none.
fn command_sets_generalize(id: &str, params: &Value) -> bool {
    match id {
        "raster.symbology" => {
            crate::cmd::raster::symbology_is_relief(params)
                && crate::cmd::f(params, "generalize")
                    .is_some_and(|v| crate::cmd::raster::relief_generalize(Some(v)).is_ok_and(|g| g > 0.0))
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_sets_generalize)),
        _ => false,
    }
}

/// A saved `layer.credit` step, whatever it sets (text, none or the file's): an older reader has no
/// such command, so the step would fail where it runs.
fn command_sets_layer_credit(id: &str, params: &Value) -> bool {
    match id {
        "layer.credit" => true,
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_sets_layer_credit)),
        _ => false,
    }
}

/// A saved `layer.addData` or `layer.addDataBytes` step that gives a `credit`: a reader that has
/// `layer.credit` alone adds the data without it, saying nothing. Null is the file's, as without it.
fn command_adds_with_credit(id: &str, params: &Value) -> bool {
    match id {
        "layer.addData" | "layer.addDataBytes" => params.get("credit").is_some_and(|v| !v.is_null()),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_adds_with_credit)),
        _ => false,
    }
}

/// Whether any of `fills` keeps a level of its own.
fn sets_fill_level(fills: &[rustgis_map::fills::FillLayer]) -> bool {
    fills.iter().any(|f| f.level.is_some())
}

/// A saved step giving a fill a level (`layer.fillLayers`) or a polygon layer's outlines one
/// (`layer.strokeLevels`'s `outlineLevel`, even `null`: an older reader takes no step without `on`):
/// an older reader would refuse the step or drop the level, so the project would draw otherwise
/// where it runs.
fn command_sets_fill_levels(id: &str, params: &Value) -> bool {
    match id {
        "layer.fillLayers" => {
            params.get("fills").and_then(Value::as_array).is_some_and(|l| l.iter().any(|f| f.get("level").is_some_and(|v| !v.is_null())))
        }
        "layer.strokeLevels" => params.get("outlineLevel").is_some(),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_sets_fill_levels)),
        _ => false,
    }
}

/// A saved `layer.lineStrokes` step giving a stroke an arrow: an older reader would refuse the
/// step, or draw the stroke as a plain line.
fn command_draws_arrows(id: &str, params: &Value) -> bool {
    match id {
        "layer.lineStrokes" => params
            .get("strokes")
            .and_then(Value::as_array)
            .is_some_and(|l| l.iter().any(|st| st.get("arrow").is_some_and(|v| !v.is_null()))),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_draws_arrows)),
        _ => false,
    }
}

/// A saved `layer.lineStrokes` step giving a stroke a gradient: an older reader would draw the
/// stroke in one colour.
fn command_fades_lines(id: &str, params: &Value) -> bool {
    match id {
        "layer.lineStrokes" => params
            .get("strokes")
            .and_then(Value::as_array)
            .is_some_and(|l| l.iter().any(|st| st.get("gradient").is_some_and(|v| !v.is_null()))),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_fades_lines)),
        _ => false,
    }
}

/// A saved `layer.symbolBy` step giving a gradient's end an expression: an older reader would leave
/// it out.
fn command_fades_by_expression(id: &str, params: &Value) -> bool {
    match id {
        "layer.symbolBy" => ["gradientFrom", "gradientTo"]
            .iter()
            .any(|key| params.get(*key).is_some_and(|v| !v.is_null() && v.as_str().is_none_or(|t| !t.trim().is_empty()))),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_fades_by_expression)),
        _ => false,
    }
}

/// A saved step choosing the values a legend of sizes draws (#3388): an older reader would leave
/// them out. Null or an empty list asks for the legend's own, which it draws.
fn command_chooses_legend_values(id: &str, params: &Value) -> bool {
    match id {
        "layer.symbology" | "layer.sizeBy" => params.get("legendValues").and_then(Value::as_array).is_some_and(|v| !v.is_empty()),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_chooses_legend_values)),
        _ => false,
    }
}

/// Whether a layer saves values chosen for its legend of sizes: those drawn now, and those of a size
/// by field kept unused.
fn chooses_legend_values(layer: &Layer) -> bool {
    lists_legend_values(&layer.renderer) || layer.size_by.as_ref().is_some_and(|by| !by.legend_values.is_empty())
}

/// Whether Proportional Symbols, a layer's or a saved style's, keep values chosen for their legend.
fn lists_legend_values(renderer: &rustgis_map::Renderer) -> bool {
    matches!(renderer, rustgis_map::Renderer::Proportional { legend_values, .. } if !legend_values.is_empty())
}

/// A saved `layer.shadow` step, whatever it sets (a shadow or none): an older reader has no such
/// command, so the step would fail where it runs (#3734).
fn command_casts_shadow(id: &str, params: &Value) -> bool {
    match id {
        "layer.shadow" => true,
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_casts_shadow)),
        _ => false,
    }
}

/// A saved `raster.georeference` that keeps its scan's fit (`keepSource`): an older reader has no
/// such parameter, so the step would warp the scan for good where it runs.
fn command_keeps_scan_fit(id: &str, params: &Value) -> bool {
    match id {
        "raster.georeference" => params.get("keepSource").and_then(Value::as_bool) == Some(true),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_keeps_scan_fit)),
        _ => false,
    }
}

/// A saved `raster.moveScan` that turns its scan (#5932): an older reader has no such parameter, so the step would lay
/// the scan over its box unturned where it runs.
fn command_turns_scan(id: &str, params: &Value) -> bool {
    match id {
        // A turn of nothing (0, a whole number of turns) turns nothing: an older reader lays it the same.
        "raster.moveScan" => {
            params.get("turn").is_some_and(|t| !t.is_null() && t.as_f64().is_none_or(|d| rustgis_map::raster::turn_degrees(d) != 0.0))
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_turns_scan)),
        _ => false,
    }
}

/// A saved step that adds or removes a layer's join (#4161): an older reader has no such command.
fn command_joins(id: &str, params: &Value) -> bool {
    match id {
        "layer.addJoin" | "layer.removeJoin" | "layer.removeAllJoins" => true,
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_joins)),
        _ => false,
    }
}

/// A saved `layer.glow` step, whatever it sets (a glow or none): an older reader has no such
/// command, so the step would fail where it runs (#3734).
fn command_casts_glow(id: &str, params: &Value) -> bool {
    match id {
        "layer.glow" => true,
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_casts_glow)),
        _ => false,
    }
}

/// A saved step that records, applies or edits a map theme: an older reader has no such command.
fn command_uses_themes(id: &str, params: &Value) -> bool {
    match id {
        "map.theme.add" | "map.theme.apply" | "map.theme.update" | "map.theme.rename" | "map.theme.remove" | "map.themes" => true,
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_themes)),
        _ => false,
    }
}

/// Whether a saved `layer.blend`, `map.addTiles` or `map.setTiles` asks for a blend `wanted` takes,
/// read as the commands read it.
fn blend_asked(id: &str, params: &Value, wanted: fn(Blend) -> bool) -> bool {
    let asks = |key: &str| crate::cmd::ps(params, key).and_then(Blend::from_code).is_some_and(wanted);
    match id {
        "layer.blend" => asks("mode") || asks("features"),
        "map.addTiles" | "map.setTiles" => asks("blend"),
        _ => false,
    }
}

/// A saved step asking for Soft Light, Hard Light, Color or Luminosity (#3998): an older reader
/// refuses the mode, so the step would fail where it runs.
fn command_blends_tones(id: &str, params: &Value) -> bool {
    match id {
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_blends_tones)),
        _ => blend_asked(id, params, Blend::is_tones),
    }
}

/// A saved step asking for the additive blend (#2521): an older reader refuses the mode, so the step
/// would fail where it runs.
fn command_blends_additively(id: &str, params: &Value) -> bool {
    match id {
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_blends_additively)),
        _ => blend_asked(id, params, |b| b == Blend::Add),
    }
}

/// A saved `layer.blend` that sets how the features blend with each other (#2521): an older reader
/// ignores the key, or refuses the step for want of a mode.
fn command_blends_features(id: &str, params: &Value) -> bool {
    match id {
        "layer.blend" => params.get("features").is_some_and(|v| !v.is_null()),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_blends_features)),
        _ => false,
    }
}

/// A saved `layer.tone` step, whatever it sets (a tone or none): an older reader has no such
/// command, so the step would fail where it runs (#5200).
fn command_sets_tone(id: &str, params: &Value) -> bool {
    match id {
        "layer.tone" => true,
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_sets_tone)),
        _ => false,
    }
}

/// A saved `layer.tone` step that masks the tone or takes its mask off (#5200): an older reader
/// passes the key over, so the tone would cover the whole layer.
fn command_masks_tone(id: &str, params: &Value) -> bool {
    match id {
        "layer.tone" => params.get("mask").is_some(),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_masks_tone)),
        _ => false,
    }
}

/// A saved `layer.mask` that masks by a raster's values (#3147): an older reader refuses the
/// object, so the step fails where it would mask.
fn command_masks_by_raster(id: &str, params: &Value) -> bool {
    match id {
        "layer.mask" => params.get("mask").is_some_and(Value::is_object),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_masks_by_raster)),
        _ => false,
    }
}

/// Whether JSON text could hide a key from the text pre-filters below: only a `\uXXXX` escape
/// can spell one of their keys' characters (letters, `_`, `{`, `:`) another way, as no short
/// escape (`\"`, `\\`, `\/`, `\n`, …) gives one, and a key's own quotes are never escaped. Inside
/// a string's JSON (a saved step's inline project) that escape's backslash is itself escaped, so
/// any run of backslashes before the `u` counts, as long as four hex digits follow. A Windows path
/// (`C:\\Users\\me`) or an escaped quote, which nearly every saved project holds, doesn't send it
/// to a full parse.
fn may_hide_a_key(text: &str) -> bool {
    text.match_indices("\\u").any(|(i, _)| text.get(i + 2..i + 6).is_some_and(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit())))
}

/// A saved `labels.placement` that has a class remove duplicates, read as the command reads it
/// (#2847): an older reader runs it without the key, saying nothing, so every label would show.
/// False or null is what an older reader keeps.
fn command_removes_duplicate_labels(id: &str, params: &Value) -> bool {
    match id {
        "labels.placement" => params.get("removeDuplicates").and_then(crate::cmd::labels::number).is_some(),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_removes_duplicate_labels)),
        _ => false,
    }
}

/// A saved `labels.placement` that has a class stack its labels (#3779): an older reader runs it
/// without the key, saying nothing, so every label would stay on one line.
fn command_stacks_labels(id: &str, params: &Value) -> bool {
    match id {
        "labels.placement" => params.get("stack").and_then(Value::as_bool) == Some(true),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_stacks_labels)),
        _ => false,
    }
}

/// A saved `labels.placement` that moves a class's crowded labels apart (#4528): an older reader
/// runs it without the key, and places them one at a time, or without its `breaks`.
fn command_repels_labels(id: &str, params: &Value) -> bool {
    match id {
        "labels.placement" => params.get("repel").is_some_and(|r| r.is_object() || r.as_bool() == Some(true)),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_repels_labels)),
        _ => false,
    }
}

/// A saved `labels.placement` that underlines the names with a line back to their feature (#4825): an
/// older reader runs it without the key, and draws their lines to the letters.
fn command_underlines_labels(id: &str, params: &Value) -> bool {
    match id {
        "labels.placement" => params.get("lineStyle").and_then(Value::as_str) == Some("underline"),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_underlines_labels)),
        _ => false,
    }
}

/// A saved `labels.placement` that ranks a class's labels by a field or an expression, or turns the
/// order round (#4826): an older reader runs it without the key, and places them in the rows' order.
fn command_ranks_labels(id: &str, params: &Value) -> bool {
    match id {
        "labels.placement" => {
            params.get("priorityField").and_then(Value::as_str).is_some_and(|t| !t.trim().is_empty())
                || params.get("priorityReversed").and_then(Value::as_bool) == Some(true)
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_ranks_labels)),
        _ => false,
    }
}

/// A saved `labels.placement` that gives a class an overrun (#4442): an older reader runs it without
/// the key, saying nothing.
fn command_overruns_labels(id: &str, params: &Value) -> bool {
    match id {
        "labels.placement" => params.get("overrun").and_then(crate::cmd::labels::number).is_some(),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_overruns_labels)),
        _ => false,
    }
}

/// A saved `labels.placement` that gives a class a minimum size (#3898): an older reader runs it
/// without the key, saying nothing, so a label that doesn't fit would be left out.
fn command_shrinks_labels(id: &str, params: &Value) -> bool {
    match id {
        "labels.placement" => params.get("minSize").and_then(crate::cmd::labels::number).is_some(),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_shrinks_labels)),
        _ => false,
    }
}

/// An older reader cannot keep a local style added directly. Inline imports use the shared
/// bounded walk in [`collect_opened_project`], without restarting it here.
fn command_adds_style_file(id: &str, params: &Value) -> bool {
    match id {
        "map.addTiles" => params.get("url").and_then(Value::as_str).map(str::trim).is_some_and(|url| {
            rustgis_map::tiles::is_local_style(url) && crate::cmd::tiles::add_kind(params, url) == Ok(rustgis_map::tiles::TileKind::Style)
        }),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_adds_style_file)),
        _ => false,
    }
}

/// A saved `map.addTiles` or `map.setTiles` drawing a tile layer's pictures nearest (#2804), read as
/// the command reads it: an older reader runs it without the key, saying nothing, so the layer would
/// stay blended. `bilinear` is what an older reader keeps.
fn command_resamples_tiles(id: &str, params: &Value) -> bool {
    match id {
        "map.addTiles" | "map.setTiles" => {
            crate::cmd::tiles::resampling(params).ok().flatten() == Some(rustgis_map::raster::Resampling::Nearest)
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_resamples_tiles)),
        _ => false,
    }
}

/// Old versions already keep the style on a tile layer, but would skip a recorded change
/// to it, including a reset to the built-in look.
fn command_styles_tiles(id: &str, params: &Value) -> bool {
    match id {
        "map.setTiles" => params.get("layers").is_some() || params.get("styleLayers").is_some(),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_styles_tiles)),
        _ => false,
    }
}

/// An older reader keeps the generated layers but replays Add with the automatic style.
fn command_chooses_flavour(id: &str, params: &Value) -> bool {
    match id {
        "map.addTiles" => params.get("flavour").is_some_and(|v| !v.is_null()),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_chooses_flavour)),
        _ => false,
    }
}

/// A mosaic whose overlaps don't go to the first input (#2595): an older reader warns that it
/// ignores `operator` and keeps the first one's values.
fn command_settles_overlaps(id: &str, params: &Value) -> bool {
    match id {
        "raster.mosaic" => params.get("operator").is_some_and(|v| !v.is_null() && v != "first"),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_settles_overlaps)),
        _ => false,
    }
}

/// A saved `map.setTiles`, `map.addTiles` or `service.add` masking a tile layer by a polygon layer
/// (#2530): an older reader runs it without the key, saying nothing, so the layer would draw whole.
/// Null or "" is what an older reader keeps.
fn command_masks_tiles(id: &str, params: &Value) -> bool {
    match id {
        "map.setTiles" | "map.addTiles" | "service.add" => params.get("mask").and_then(Value::as_str).is_some_and(|n| !n.trim().is_empty()),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_masks_tiles)),
        _ => false,
    }
}

/// A reader can understand a saved expression without knowing how to build a composite.
fn command_composites_in_earth_engine(id: &str, params: &Value) -> bool {
    id == "ee.composite"
        || (id == "script.run"
            && params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_composites_in_earth_engine)))
}

/// A saved `ee.add` with an expression or `ee.renew` (#5550).
fn command_computes_in_earth_engine(id: &str, params: &Value) -> bool {
    match id {
        "ee.add" => params.get("expression").is_some_and(|e| !e.is_null()),
        "ee.renew" => true,
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_computes_in_earth_engine)),
        _ => false,
    }
}

/// A tile layer switched to physical units, or added so (#3955): an older reader would refuse the
/// key or the address, or draw the values as stored under a range in physical units.
fn command_scales_tiles(id: &str, params: &Value) -> bool {
    match id {
        "map.setTiles" => params.get("scaled").and_then(crate::cmd::bool_value) == Some(true),
        "map.addTiles" => params.get("url").and_then(Value::as_str).is_some_and(address_scaled),
        // A dated series or a data cube's file added in physical units, by the key or its address.
        "layer.addUrl" => {
            let url = params.get("url").and_then(Value::as_str);
            let tiled = params.get("cube").and_then(crate::cmd::bool_value) == Some(true)
                || url.is_some_and(|u| crate::render::rustgis_tiles::cog::split(u).1.cube)
                || ["start", "end", "unit", "interval", "dates"].iter().any(|k| params.get(*k).is_some_and(|v| !v.is_null()))
                || url.is_some_and(rustgis_data::time::is_template);
            // Embeddings are added stored whatever `scaled` says.
            let aef = url.is_some_and(|u| crate::render::rustgis_tiles::cog::split(u).1.aef);
            url.is_some_and(address_scaled) || (tiled && !aef && params.get("scaled").and_then(crate::cmd::bool_value) == Some(true))
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_scales_tiles)),
        _ => false,
    }
}

/// A layout text holding a layer statistic (#2853): an older reader prints the token as written.
fn text_statistics(e: &rustgis_map::layout::Element) -> bool {
    e.kind.dynamic_text().is_some_and(|text| !rustgis_map::layout::stat_tokens(text).is_empty())
}

/// A presentation with a layer statistic in the title of a map page, which draws it over its map
/// frame (#2853); the title of a page with no map frame is drawn as written.
fn presentation_uses_text_statistics(p: &rustgis_map::presentation::Presentation) -> bool {
    p.pages.iter().any(|page| {
        matches!(page.kind, rustgis_map::presentation::PageKind::Map { .. }) && !rustgis_map::layout::stat_tokens(&page.title).is_empty()
    })
}

/// A text, or a list of texts, with a layer statistic in one of them.
fn holds_statistic(v: &Value) -> bool {
    match v {
        Value::String(t) => !rustgis_map::layout::stat_tokens(t).is_empty(),
        Value::Array(texts) => texts.iter().any(holds_statistic),
        _ => false,
    }
}

/// [`holds_statistic`] for a list read as one text, its entries joined by `sep`: a token may be split
/// across them.
fn holds_statistic_joined(v: &Value, sep: &str) -> bool {
    match v {
        Value::Array(texts) => holds_statistic(&Value::String(texts.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(sep))),
        other => holds_statistic(other),
    }
}

/// What the JSON of a layout or presentation shows of a layer statistic (#2853): a file with none
/// of these keys has none, so only the others are parsed.
const STATISTIC_KEYS: [&str; 5] = ["{count:", "{sum:", "{mean:", "{min:", "{max:"];

/// A layout command that gives a text a layer statistic (#2853), read as a text reads its tokens
/// ([`rustgis_map::layout::stat_tokens`]): only a text takes `"text"`.
fn command_uses_text_statistics(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => params.get("text").is_some_and(holds_statistic),
        // The texts a publication layout is made of, which keep the tokens as they are written.
        "layout.publication" => {
            let joined = |keys: &[&str], sep: &str| keys.iter().any(|k| params.get(*k).is_some_and(|v| holds_statistic_joined(v, sep)));
            // A title, subtitle, note or author given as a list is joined with a space, the sources
            // and the reference with a line break, as `publication` reads them; each heading is a
            // text of its own.
            joined(&["title", "subtitle", "note", "author"], " ")
                || joined(&["sources", "reference"], "\n")
                || params.get("headings").is_some_and(holds_statistic)
        }
        // A map page's title, which the page draws over its map frame; `updatePage` doesn't say the
        // kind of the page it changes, so a title with a token counts.
        "presentation.mapPage" | "presentation.updatePage" => params.get("title").is_some_and(holds_statistic),
        // A layout file, read as each of these commands reads its own (`imported_layout_text`).
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &STATISTIC_KEYS, text_statistics),
        "presentation.import" => walk_inline_text(params)
            .map(|(_, t)| t)
            .filter(|t| STATISTIC_KEYS.iter().any(|key| t.contains(key)) || may_hide_a_key(t))
            .and_then(|t| serde_json::from_str::<rustgis_map::presentation::Presentation>(&t).ok())
            .is_some_and(|p| presentation_uses_text_statistics(&p)),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_text_statistics)),
        _ => false,
    }
}

/// A saved `labels.placement` that gives a class a clearance other than 2, read as the command
/// reads it (#2828): an older reader runs it without the key, saying nothing, so the labels would
/// keep 2 points apart as before. 2 or null is what an older reader keeps.
fn command_clears_labels(id: &str, params: &Value) -> bool {
    match id {
        "labels.placement" => params
            .get("clearance")
            .and_then(crate::cmd::labels::number)
            .is_some_and(|c| rustgis_map::symbology::label_clearance(c) != rustgis_map::symbology::DEFAULT_LABEL_CLEARANCE),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_clears_labels)),
        _ => false,
    }
}

/// A saved `labels.placement` that makes a layer an obstacle (#3526), read as the command reads
/// it: an older reader runs it without the key, saying nothing. 0 or null is what it keeps.
fn command_sets_obstacles(id: &str, params: &Value) -> bool {
    match id {
        "labels.placement" => {
            params.get("obstacleWeight").and_then(crate::cmd::labels::number).is_some_and(|w| rustgis_map::symbology::label_weight(w) > 0)
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_sets_obstacles)),
        _ => false,
    }
}

/// A saved `layer.aggregation` that draws a heat map (#882 piece 8b): an older reader refuses the
/// shape, so the command would fail there.
fn command_draws_heat_map(id: &str, params: &Value) -> bool {
    match id {
        "layer.aggregation" => params.get("shape").and_then(Value::as_str) == Some("heatmap"),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_draws_heat_map)),
        _ => false,
    }
}

/// A saved `labels.placement` that gives a class a weight other than 5, read as the command reads
/// it (#2803): an older reader runs it without the key, saying nothing, so the labels would compete
/// as before. 5 or null is what an older reader keeps.
fn command_weighs_labels(id: &str, params: &Value) -> bool {
    match id {
        "labels.placement" => params
            .get("weight")
            .and_then(crate::cmd::labels::number)
            .is_some_and(|w| rustgis_map::symbology::label_weight(w) != rustgis_map::symbology::DEFAULT_LABEL_WEIGHT),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_weighs_labels)),
        _ => false,
    }
}

/// A saved `map.graticule` that switches to the MGRS grid, its type read as the command reads it:
/// an older reader refuses the type, so the command would fail there.
fn command_draws_mgrs_graticule(id: &str, params: &Value) -> bool {
    match id {
        "map.graticule" => params
            .get("type")
            .and_then(Value::as_str)
            .and_then(rustgis_map::graticule::GraticuleType::from_name)
            .is_some_and(|t| t == rustgis_map::graticule::GraticuleType::Mgrs),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_draws_mgrs_graticule)),
        _ => false,
    }
}

/// A saved `map.graticule` that sets whether the grid draws over the layers, or puts the default
/// back with `null`: an older reader ignores the key, and without `on`, `type` or `crs` it toggles
/// the grid where this one keeps it as it is, so any value needs it.
fn command_puts_graticule_on_top(id: &str, params: &Value) -> bool {
    match id {
        "map.graticule" => params.get("onTop").is_some(),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_puts_graticule_on_top)),
        _ => false,
    }
}

/// A saved `map.graticule` that sets the grid's color, or puts the palette's back with `null` or
/// `""`: an older reader ignores the key, and without `on`, `type` or `crs` it toggles the grid
/// where this one keeps it as it is, so any value needs it.
fn command_colors_graticule(id: &str, params: &Value) -> bool {
    match id {
        "map.graticule" => params.get("color").is_some(),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_colors_graticule)),
        _ => false,
    }
}

/// A saved `edit.snapping` that sets a target beyond vertex, edge and end (#4876): an older reader
/// ignores the key, and without `on` it toggles snapping, so any value needs it.
fn command_sets_snapping_modes(id: &str, params: &Value) -> bool {
    match id {
        "edit.snapping" => ["midpoint", "intersection", "center", "quadrant", "geometricCenter"].iter().any(|k| params.get(k).is_some()),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_sets_snapping_modes)),
        _ => false,
    }
}

/// A layout command that sizes a legend's text, a scale bar's labels or a grid's labels other
/// than their default (#2581): an older reader warns that it ignores `textSize` or `labelSize`
/// and draws them at the default. `null` or the element's default (a legend's 9 points, a scale
/// bar's or a grid's 8) need nothing. A saved `layout.update` isn't told which element it
/// changes, so any `textSize` but `null` requires it there, as for the other layout keys; a
/// grid's size is one of its `"grid"` options there.
fn command_uses_text_size(id: &str, params: &Value) -> bool {
    use rustgis_map::layout::{GRID_LABEL_PT, LEGEND_TEXT_PT, SCALE_BAR_TEXT_PT};
    let sized = |p: &Value, key: &str, default: f64| p.get(key).is_some_and(|v| !v.is_null() && v.as_f64() != Some(default));
    let kind = |k: &str| params.get("kind").and_then(Value::as_str).is_some_and(|v| v.trim().eq_ignore_ascii_case(k));
    match id {
        "layout.addElement" => {
            (kind("legend") && sized(params, "textSize", LEGEND_TEXT_PT))
                || (kind("scaleBar") && sized(params, "textSize", SCALE_BAR_TEXT_PT))
                || (kind("grid") && sized(params, "labelSize", GRID_LABEL_PT))
        }
        "layout.update" => {
            params.get("textSize").is_some_and(|v| !v.is_null()) || params.get("grid").is_some_and(|g| sized(g, "labelSize", GRID_LABEL_PT))
        }
        "layout.import" | "report.existingTemplate" => {
            imported_layout_uses(id, params, &["\"text_size\"", "\"label_size\""], |e| e.kind.has_custom_text_size())
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_text_size)),
        _ => false,
    }
}

/// Whether a layout element is a legend that fits its box by shrinking its text or adding columns,
/// leaves its layer names off, or has more than three columns, once brought into range: an older
/// reader would draw it at its size, its names shown and in three columns.
fn legends_fitting(e: &rustgis_map::layout::Element) -> bool {
    e.kind.legend_uses_fit()
}

/// A layout command that gives a legend a fit, leaves its layer names off or lays it in more than
/// three columns: an older reader ignores `showLayerNames`, refuses a legend's `fit` names as a
/// scale bar's, or ignores them on a legend, and takes three columns at most. Each key is read on
/// its own by the command's own reader ([`crate::cmd::layout::legend_fit_param`],
/// [`crate::cmd::layout::legend_names_param`], [`crate::cmd::layout::legend_columns_param`]), so
/// one the command refuses doesn't hide another one set. `"manual"`, `true`, three columns or
/// fewer and `null` keep a legend as an older reader draws it; a scale bar's fit names aren't a
/// legend's, and a value the command refuses changes nothing, so neither needs it. A key given to
/// another kind counts too, though its command refuses it: an over-count that asks for the
/// capability sooner, never a missing one. An imported layout file requires it for such a legend
/// once its layout is read into range, so a fit or layer-names value that isn't one, read as the
/// default, needs nothing.
fn command_uses_legend_fit(id: &str, params: &Value) -> bool {
    use crate::cmd::layout::{legend_columns_param, legend_fit_param, legend_names_param};
    use rustgis_map::layout::{LEGEND_COLUMNS_BEFORE_FIT, LegendFit};
    match id {
        "layout.addElement" | "layout.update" => {
            legend_fit_param(params).is_ok_and(|fit| fit.is_some_and(|fit| fit != LegendFit::Manual))
                || legend_names_param(params) == Ok(Some(false))
                || legend_columns_param(params).is_ok_and(|n| n.is_some_and(|n| n > LEGEND_COLUMNS_BEFORE_FIT))
        }
        // A layout file, read as each of these commands reads its own (`imported_layout_text`).
        "layout.import" | "report.existingTemplate" => {
            imported_layout_uses(id, params, &["\"fit\"", "\"show_layer_names\"", "\"columns\""], legends_fitting)
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_fit)),
        _ => false,
    }
}

/// A layout command that gives a legend its own text for a class (#3187): an older reader ignores
/// `classLabels`, and a legend saved with them, drawing the layer's labels. `null`, a blank text
/// and an empty object only give those back.
fn command_uses_legend_class_labels(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => params.get("classLabels").and_then(Value::as_object).is_some_and(|layers| {
            layers
                .values()
                .filter_map(Value::as_object)
                .any(|classes| classes.values().any(|t| t.as_str().is_some_and(|t| !t.trim().is_empty())))
        }),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"class_labels\""], legend_labels_classes),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_class_labels)),
        _ => false,
    }
}

/// Whether a layout element is a legend with its own text for a class.
fn legend_labels_classes(e: &rustgis_map::layout::Element) -> bool {
    e.kind.legend_labels_classes()
}

/// A layout command that leaves a class out of a legend (#3735): an older reader ignores
/// `hiddenClasses`, and a legend saved with them, listing every class. `null`, an empty list and
/// an empty object only list them again.
fn command_uses_legend_hidden_classes(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => params
            .get("hiddenClasses")
            .and_then(Value::as_object)
            .is_some_and(|layers| layers.values().filter_map(Value::as_array).any(|classes| !classes.is_empty())),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"hidden_classes\""], legend_hides_classes),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_hidden_classes)),
        _ => false,
    }
}

/// Whether a layout element is a legend that leaves a class out.
fn legend_hides_classes(e: &rustgis_map::layout::Element) -> bool {
    e.kind.legend_hides_classes()
}

/// A layout command that gives a legend headings (#5196): an older reader ignores `headings`, and a
/// legend saved with them, listing its rows without their blocks. `null` and an empty list only
/// take them off.
fn command_uses_legend_headings(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => params.get("headings").and_then(Value::as_array).is_some_and(|h| !h.is_empty()),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"headings\""], legend_has_headings),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_headings)),
        _ => false,
    }
}

/// Whether a layout element is a legend with headings.
fn legend_has_headings(e: &rustgis_map::layout::Element) -> bool {
    e.kind.legend_has_headings()
}

/// Whether a command's `classDetails` gives a class one of the parts `keys`, not blank.
fn gives_class_detail(params: &Value, keys: &[&str]) -> bool {
    has_class_detail(params, |d| keys.iter().any(|k| d.get(k).and_then(Value::as_str).is_some_and(|t| !t.trim().is_empty())))
}

/// Whether a command's `classDetails` has a class whose details `wanted` finds.
fn has_class_detail(params: &Value, wanted: impl Fn(&Value) -> bool) -> bool {
    params.get("classDetails").and_then(Value::as_object).is_some_and(|layers| {
        let mut classes = layers.values().filter_map(Value::as_object).flat_map(|c| c.values());
        classes.any(&wanted)
    })
}

/// A layout command that names a `text` for a legend's class (#5196): a reader that knows codes and
/// titles alone refuses the key, even one that takes a text off, though it keeps a saved legend's
/// text and says it isn't drawn.
fn command_uses_legend_class_texts(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => has_class_detail(params, |d| d.get("text").is_some()),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_class_texts)),
        _ => false,
    }
}

/// A layout command that reads the details of a layer's classes from its fields (#5196), each named by
/// a text: a reader that knows only the details given class by class refuses it. The legend it makes
/// holds what it read as those, and asks for no more than them.
fn command_uses_legend_class_fields(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => has_class_detail(params, Value::is_string),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_class_fields)),
        _ => false,
    }
}

/// A layout command that gives a legend's class a code, a title or a text (#5196): an older reader ignores
/// `classDetails`, and a legend saved with them, writing the labels alone. `null`, a blank one and
/// an empty object only take them off.
fn command_uses_legend_class_titles(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => gives_class_detail(params, &["code", "title", "text"]),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"class_details\""], legend_details_classes),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_class_titles)),
        _ => false,
    }
}

/// Whether a layout element is a legend that gives a class a code, title or text.
fn legend_details_classes(e: &rustgis_map::layout::Element) -> bool {
    e.kind.legend_details_classes()
}

/// A layout command that gives a legend's layer or class a patch of its own (#3735): an older reader
/// ignores `patches`, and a legend saved with them, drawing the symbols. `null` and an empty object
/// only give the symbols back, as does a layer's or class's `null` or `{}`.
fn command_uses_legend_patches(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => params.get("patches").and_then(Value::as_object).is_some_and(|layers| {
            layers
                .values()
                .filter_map(Value::as_object)
                .any(|o| o.values().any(|v| !v.is_null() && v.as_object().is_none_or(|c| !c.is_empty())))
        }),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"patches\""], legend_has_patches),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_patches)),
        _ => false,
    }
}

/// Whether a layout element is a legend with a patch of its own.
fn legend_has_patches(e: &rustgis_map::layout::Element) -> bool {
    e.kind.legend_has_patches()
}

/// A layout command that gives a legend its own order of layers (#3279): an older reader ignores
/// `layerOrder`, and a legend saved with it, listing them as the map draws them. `null` and an
/// empty list only give the map's order back.
fn command_uses_legend_order(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => params.get("layerOrder").and_then(Value::as_array).is_some_and(|names| !names.is_empty()),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"layer_order\""], legend_orders_layers),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_order)),
        _ => false,
    }
}

/// Whether a layout element is a legend with its own order of layers.
fn legend_orders_layers(e: &rustgis_map::layout::Element) -> bool {
    matches!(&e.kind, rustgis_map::layout::ElementKind::Legend { layer_order, .. } if !layer_order.is_empty())
}

/// A layout command that gives a legend the layers its columns start at (#3445): an older reader
/// ignores `columnBreaks`, and a legend saved with them, sharing its rows out itself. `null` and
/// an empty list only take them off.
fn command_uses_legend_column_breaks(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => {
            params.get("columnBreaks").and_then(Value::as_array).is_some_and(|names| !names.is_empty())
        }
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"column_breaks\""], legend_breaks_columns),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_column_breaks)),
        _ => false,
    }
}

/// Whether a layout element is a legend that says where its columns start.
fn legend_breaks_columns(e: &rustgis_map::layout::Element) -> bool {
    matches!(&e.kind, rustgis_map::layout::ElementKind::Legend { column_breaks, .. } if !column_breaks.is_empty())
}

/// A layout command that lays a legend in one row (#3487): an older reader ignores `oneRow`, and a
/// legend saved with it, drawing its rows in one column. `false` and `null` ask for what it draws.
fn command_uses_legend_one_row(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => matches!(crate::cmd::layout::legend_one_row_param(params), Ok(Some(true))),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"one_row\""], legend_in_one_row),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_one_row)),
        _ => false,
    }
}

/// Whether a layout element is a legend in one row.
fn legend_in_one_row(e: &rustgis_map::layout::Element) -> bool {
    matches!(&e.kind, rustgis_map::layout::ElementKind::Legend { one_row: true, .. })
}

/// A layout command that makes a legend show feature counts (#3237): an older reader ignores
/// `showCounts`, and a legend saved with it, drawing no numbers. `false` and `null` ask for what
/// it draws.
fn command_uses_legend_counts(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => crate::cmd::layout::legend_counts_param(params) == Ok(Some(true)),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"show_counts\""], legend_counts_features),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_counts)),
        _ => false,
    }
}

/// Whether a layout element is a legend that shows feature counts.
fn legend_counts_features(e: &rustgis_map::layout::Element) -> bool {
    e.kind.legend_counts_features()
}

/// A layout command that gives a legend a subtitle (#3324): an older reader ignores `subtitle`,
/// and a legend saved with it, drawing none. `""` and `null` ask for what it draws.
fn command_uses_legend_subtitle(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => {
            crate::cmd::layout::legend_subtitle_param(params).is_ok_and(|t| t.is_some_and(|t| !t.is_empty()))
        }
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"subtitle\""], legend_subtitle_features),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_subtitle)),
        _ => false,
    }
}

/// A layout command that gives a legend patches of another size than the default (#3559): an older
/// reader ignores `patchWidth` and `patchHeight`, and saves the legend again without them,
/// drawing the patches at the default. The defaults and `null` ask for what it draws.
fn command_uses_legend_patch_size(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => {
            let (width, height) =
                (crate::cmd::layout::legend_patch_width_param(params), crate::cmd::layout::legend_patch_height_param(params));
            width.is_ok_and(|w| w.is_some_and(|w| w != rustgis_map::layout::LEGEND_PATCH_WIDTH_PT))
                || height.is_ok_and(|h| h.is_some_and(|h| h != rustgis_map::layout::LEGEND_PATCH_HEIGHT_PT))
        }
        "layout.import" | "report.existingTemplate" => {
            imported_layout_uses(id, params, &["\"patch_width\"", "\"patch_height\""], legend_patch_features)
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_patch_size)),
        _ => false,
    }
}

/// A layout command that gives a legend area patches of another shape than a rectangle (#3835): an
/// older reader ignores `patchShape` and saves the legend again without it, drawing rectangles. A
/// rectangle and `null` ask for what it draws.
fn command_uses_legend_patch_shape(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => {
            crate::cmd::layout::legend_patch_shape_param(params).is_ok_and(|s| s.is_some_and(|s| !s.is_rectangle()))
        }
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"patch_shape\""], legend_patch_shape_features),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_patch_shape)),
        _ => false,
    }
}

/// A layout command that gives a legend straight line rows (#3736): an older reader ignores
/// `linePatch` and saves the legend again without it, drawing zigzags. A zigzag and `null` ask for
/// what it draws.
fn command_uses_legend_line_patch(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => {
            crate::cmd::layout::legend_line_patch_param(params).is_ok_and(|l| l.is_some_and(|l| !l.is_zigzag()))
        }
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"line_patch\""], legend_line_patch_features),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_line_patch)),
        _ => false,
    }
}

/// A layout command that sizes a legend's point symbols or spaces its rows (#3736): an older reader
/// ignores the keys and saves the legend again without them. Their defaults and `null` ask for what
/// it draws.
fn command_uses_legend_scaling(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => {
            crate::cmd::layout::legend_scaling_param(params, Default::default()).is_ok_and(|s| !s.is_usual())
        }
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"scaling\""], legend_scaling_features),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_scaling)),
        _ => false,
    }
}

/// A layout command that gives a legend a width to break its names and labels at (#3854): an
/// older reader ignores `wrapWidth` and saves the legend again without it, drawing one line each. 0
/// and `null` ask for what it draws.
fn command_uses_legend_wrap(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => crate::cmd::layout::legend_wrap_width_param(params).is_ok_and(|w| w.flatten().is_some()),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"wrap_width\""], legend_wrap_features),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_wrap)),
        _ => false,
    }
}

/// Whether a layout element is a legend whose names and labels are broken at a width.
fn legend_wrap_features(e: &rustgis_map::layout::Element) -> bool {
    e.kind.legend_wrap_features()
}

/// Whether a layout element is a legend whose area patches aren't rectangles.
fn legend_patch_shape_features(e: &rustgis_map::layout::Element) -> bool {
    e.kind.legend_patch_shape_features()
}

/// Whether a layout element is a legend whose line rows aren't zigzags.
fn legend_line_patch_features(e: &rustgis_map::layout::Element) -> bool {
    e.kind.legend_line_patch_features()
}

/// Whether a layout element is a legend whose point symbols or rows aren't sized and spaced as usual.
fn legend_scaling_features(e: &rustgis_map::layout::Element) -> bool {
    e.kind.legend_scaling_features()
}

/// Whether a layout element is a legend whose patches aren't at the default size.
fn legend_patch_features(e: &rustgis_map::layout::Element) -> bool {
    e.kind.legend_patch_features()
}

/// A layout command that may give a frame more than one extent indicator, or names one of
/// several (#3394): an older reader replaces the indicator on adding another, and ignores `of`
/// and `remove`. A saved command can't tell what its frame outlines already, so every indicator
/// added needs it.
fn command_uses_extent_indicators(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" => params.get("kind").and_then(Value::as_str) == Some("extentIndicator"),
        "layout.update" => params
            .get("extentIndicator")
            .is_some_and(|v| v.get("of").is_some_and(|of| !of.is_null()) || v.get("remove") == Some(&Value::Bool(true))),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"more_extents\""], extent_indicators_features),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_extent_indicators)),
        _ => false,
    }
}

/// Whether a layout element is a map frame that outlines more than one other frame.
fn extent_indicators_features(e: &rustgis_map::layout::Element) -> bool {
    e.kind.has_more_extents()
}

/// A layout command that numbers a frame's extent indicators (#3394): an older reader ignores
/// `extentNumbers`, and a frame saved with it, drawing no numbers. `false` and `null` ask for what
/// it draws.
fn command_numbers_extents(id: &str, params: &Value) -> bool {
    match id {
        "layout.update" => params.get("extentNumbers") == Some(&Value::Bool(true)),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"extent_numbers\""], extent_numbers_features),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_numbers_extents)),
        _ => false,
    }
}

/// Whether a layout element is a map frame that numbers its extent indicators.
fn extent_numbers_features(e: &rustgis_map::layout::Element) -> bool {
    e.kind.numbers_extents()
}

/// A layout command that leaves the map's graticule out of a frame (#3261): an older reader
/// ignores `mapGraticule`, and a frame saved with it off, drawing the graticule. `true` and `null`
/// ask for what it draws.
fn command_hides_graticule(id: &str, params: &Value) -> bool {
    match id {
        "layout.addFrame" | "layout.update" | "layout.publication" => params.get("mapGraticule") == Some(&Value::Bool(false)),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"hide_graticule\""], hide_graticule_features),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_hides_graticule)),
        _ => false,
    }
}

/// Whether a layout element is a map frame that leaves out its map's graticule.
fn hide_graticule_features(e: &rustgis_map::layout::Element) -> bool {
    e.kind.hides_graticule()
}

/// A layout command that gives a map frame a map theme to follow (#4887): an older reader ignores
/// `theme`, and a frame saved with it, drawing what the map shows. Any value but `null` counts, as
/// `null` asks for none.
fn command_themes_frames(id: &str, params: &Value) -> bool {
    match id {
        "layout.addFrame" | "layout.update" => params.get("theme").is_some_and(|v| !v.is_null()),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"theme\""], frame_theme_features),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_themes_frames)),
        _ => false,
    }
}

/// Whether a layout element is a map frame that follows a map theme.
fn frame_theme_features(e: &rustgis_map::layout::Element) -> bool {
    e.kind.theme().is_some()
}

/// A layout command that fills an extent indicator (#4019): an older reader refuses the key (on
/// adding) or ignores it (on updating), and a frame saved with a fill draws the outline alone.
/// Any value but `null` counts, as `null` asks for no fill.
fn command_fills_extents(id: &str, params: &Value) -> bool {
    let gives = |p: &Value| p.get("fill").is_some_and(|v| !v.is_null());
    match id {
        "layout.addElement" => params.get("kind").and_then(Value::as_str) == Some("extentIndicator") && gives(params),
        "layout.update" => params.get("extentIndicator").is_some_and(gives),
        "layout.import" | "report.existingTemplate" => {
            imported_layout_uses(id, params, &["\"extent_fill\"", "\"more_extents\""], extent_fill_features)
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_fills_extents)),
        _ => false,
    }
}

/// Whether a layout element is a map frame with an extent indicator filled.
fn extent_fill_features(e: &rustgis_map::layout::Element) -> bool {
    e.kind.has_extent_fill()
}

/// A layout command that shapes a map frame by a layer's polygons (#3457): an older reader
/// refuses the shape, given as an object, and can't read a frame saved with it.
fn command_shapes_frames_by_layer(id: &str, params: &Value) -> bool {
    match id {
        "layout.addFrame" => params.get("shape").is_some_and(Value::is_object),
        // An older `layout.update` takes no shape at all: a string one would be lost too.
        "layout.update" => params.get("shape").is_some_and(|v| !v.is_null()),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"Layer\""], frame_layer_shape_features),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_shapes_frames_by_layer)),
        _ => false,
    }
}

/// Whether a layout element is a map frame shaped by a layer's polygons.
fn frame_layer_shape_features(e: &rustgis_map::layout::Element) -> bool {
    matches!(e.kind, rustgis_map::layout::ElementKind::MapFrame { shape: rustgis_map::layout::FrameShape::Layer { .. }, .. })
}

/// A layout command that shapes a map frame by a layer's polygons with a buffer round them (#3457):
/// a reader that takes the shape but not its `buffer` ignores it, in the command and in a frame
/// saved with it, drawing the polygons' own outline. None, or one the command refuses, leaves
/// nothing to ignore. A layout is read through for its shape's `"Layer"`, as a shape's values can be
/// given in order, without the key `buffer`.
fn command_buffers_frame_shapes(id: &str, params: &Value) -> bool {
    match id {
        "layout.addFrame" | "layout.update" => crate::cmd::layout::frame_shape(params).is_ok_and(|shape| buffered_shape(&shape)),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"Layer\""], frame_shape_buffer_features),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_buffers_frame_shapes)),
        _ => false,
    }
}

/// Whether a layout element is a map frame shaped by a layer's polygons with a buffer round them.
fn frame_shape_buffer_features(e: &rustgis_map::layout::Element) -> bool {
    matches!(&e.kind, rustgis_map::layout::ElementKind::MapFrame { shape, .. } if buffered_shape(shape))
}

fn buffered_shape(shape: &rustgis_map::layout::FrameShape) -> bool {
    matches!(shape, rustgis_map::layout::FrameShape::Layer { buffer, .. } if *buffer != 0.0)
}

/// A layout command that shapes a map frame by a layer's selected polygons alone (#5083): a reader
/// that takes the shape but not `selectedOnly` ignores it, in the command and in a frame saved with
/// it, showing every polygon. Off, or one the command refuses, leaves nothing to ignore. A layout is
/// read through as [`command_buffers_frame_shapes`] reads one.
fn command_shapes_frames_by_selection(id: &str, params: &Value) -> bool {
    match id {
        "layout.addFrame" | "layout.update" => crate::cmd::layout::frame_shape(params).is_ok_and(|shape| selected_shape(&shape)),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"Layer\""], frame_shape_selected_features),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_shapes_frames_by_selection)),
        _ => false,
    }
}

/// Whether a layout element is a map frame shaped by a layer's selected polygons alone.
fn frame_shape_selected_features(e: &rustgis_map::layout::Element) -> bool {
    matches!(&e.kind, rustgis_map::layout::ElementKind::MapFrame { shape, .. } if selected_shape(shape))
}

fn selected_shape(shape: &rustgis_map::layout::FrameShape) -> bool {
    matches!(shape, rustgis_map::layout::FrameShape::Layer { selected_only: true, .. })
}

/// A layout command that nests a legend's sizes (#3347): an older reader ignores `sizes`, and a
/// legend saved with it, drawing rows. `"rows"` and `null` ask for what it draws.
fn command_uses_legend_nested_sizes(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => {
            crate::cmd::layout::legend_sizes_param(params) == Ok(Some(rustgis_map::layout::LegendSizes::Nested))
        }
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"sizes\""], legend_nested_sizes_features),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_nested_sizes)),
        _ => false,
    }
}

/// Whether a layout element is a legend that draws sizes nested.
fn legend_nested_sizes_features(e: &rustgis_map::layout::Element) -> bool {
    e.kind.legend_nested_sizes_features()
}

/// Whether a layout element is a legend with a subtitle.
fn legend_subtitle_features(e: &rustgis_map::layout::Element) -> bool {
    e.kind.legend_subtitle_features()
}

/// Whether a layout element is a picture that keeps the file it was read from: an older reader
/// would draw it without its file, the word Picture where it has no image, and save it again
/// without the file.
fn pictures_with_files(e: &rustgis_map::layout::Element) -> bool {
    e.kind.picture_source().is_some()
}

/// A layout command that gives a picture an image or a path, or brings in one that keeps its file:
/// a saved `layout.update` with `image` or `path` given and not null, which an older reader
/// ignores, leaving the picture as it was (judged by presence alone,
/// [`crate::cmd::layout::gives_picture`]: a value the command refuses changes nothing, so it only
/// asks for the capability sooner, never misses it); a `layout.import` or `report.existingTemplate`
/// whose layout has a picture with a file the kept rule keeps, so a junk one needs nothing; and a
/// script with such a line. A `layout.addElement` with a `path` needs nothing: an older reader adds
/// the same picture, only without remembering its file.
fn command_uses_picture_source(id: &str, params: &Value) -> bool {
    match id {
        "layout.update" => crate::cmd::layout::gives_picture(params),
        // A layout file, read as each of these commands reads its own (`imported_layout_text`).
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"source\""], pictures_with_files),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_picture_source)),
        _ => false,
    }
}

/// A layout command that changes a map frame's border (#2557): an older reader warns that it
/// ignores `border` and draws the default one. `null` only gives the default back, which an older
/// reader's frames always have.
fn command_uses_frame_border(id: &str, params: &Value) -> bool {
    match id {
        "layout.update" => params.get("border").is_some_and(|b| !b.is_null()),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"border_"], |e| e.kind.has_custom_border()),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_frame_border)),
        _ => false,
    }
}

/// A layout command that adds or changes a map frame's section lines (#2863): an older reader
/// refuses the kind `section`, and warns that it ignores a frame's `section`, drawing none.
fn command_uses_section(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" => params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case("section")),
        "layout.update" => params.get("section").is_some_and(|v| !v.is_null()),
        // A layout file, read as each of these commands reads its own (`imported_layout_text`).
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"sections\""], |e| e.kind.has_sections()),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_section)),
        _ => false,
    }
}

/// A profile filled by a layer's polygons (#5194).
fn uses_profile_fills(e: &rustgis_map::layout::Element) -> bool {
    matches!(&e.kind, rustgis_map::layout::ElementKind::Profile(p) if p.fills.is_some())
}

/// A layout command that gives a profile `fills` (#5194), which an older reader ignores.
fn command_uses_profile_fills(id: &str, params: &Value) -> bool {
    let filled = params.get("fills").is_some_and(|v| !v.is_null());
    match id {
        "layout.addElement" => {
            filled && params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case("profile"))
        }
        "layout.update" => filled,
        // A layout file, read as each of these commands reads its own (`imported_layout_text`).
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"fills\""], uses_profile_fills),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_profile_fills)),
        _ => false,
    }
}

/// A map frame with a section over the ground, or a profile with an exaggeration (#5194).
fn uses_section_line(e: &rustgis_map::layout::Element) -> bool {
    match &e.kind {
        rustgis_map::layout::ElementKind::MapFrame { sections, .. } => sections.iter().any(|s| s.line.path().is_some()),
        rustgis_map::layout::ElementKind::Profile(p) => p.exaggeration.is_some(),
        _ => false,
    }
}

/// A layout command that adds or changes a section over the ground (#5194), or gives a profile an
/// `exaggeration`: an older reader refuses the direction and ignores the key.
fn command_uses_section_line(id: &str, params: &Value) -> bool {
    let over_ground = |p: &Value| {
        p.get("direction").and_then(Value::as_str).is_some_and(|d| ["line", "path"].iter().any(|k| d.trim().eq_ignore_ascii_case(k)))
            || ["from", "to", "where", "points"].iter().any(|k| p.get(*k).is_some_and(|v| !v.is_null()))
    };
    let exaggerated = params.get("exaggeration").is_some_and(|v| !v.is_null());
    match id {
        "layout.addElement" => params.get("kind").and_then(Value::as_str).is_some_and(|k| {
            k.trim().eq_ignore_ascii_case("section") && over_ground(params) || k.trim().eq_ignore_ascii_case("profile") && exaggerated
        }),
        "layout.update" => exaggerated || params.get("section").is_some_and(over_ground),
        // A layout file, read as each of these commands reads its own (`imported_layout_text`).
        "layout.import" | "report.existingTemplate" => {
            imported_layout_uses(id, params, &["\"Line\"", "\"Path\"", "\"exaggeration\""], uses_section_line)
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_section_line)),
        _ => false,
    }
}

/// A map frame with a section that has ticks, or a profile at its frame's scale (#5194).
fn uses_section_scale(e: &rustgis_map::layout::Element) -> bool {
    match &e.kind {
        rustgis_map::layout::ElementKind::MapFrame { sections, .. } => sections.iter().any(|s| s.ticks.is_some()),
        rustgis_map::layout::ElementKind::Profile(p) => p.frame_scale,
        _ => false,
    }
}

/// A layout command that gives a section `ticks` or a profile the `scale` "frame" (#5194), which an
/// older reader ignores.
fn command_uses_section_scale(id: &str, params: &Value) -> bool {
    let ticked = |p: &Value| p.get("ticks").is_some_and(|v| !v.is_null());
    let scaled = params.get("scale").and_then(Value::as_str).is_some_and(|s| s.trim().eq_ignore_ascii_case("frame"));
    match id {
        "layout.addElement" => params.get("kind").and_then(Value::as_str).is_some_and(|k| {
            k.trim().eq_ignore_ascii_case("section") && ticked(params) || k.trim().eq_ignore_ascii_case("profile") && scaled
        }),
        "layout.update" => scaled || params.get("section").is_some_and(ticked),
        // A layout file, read as each of these commands reads its own (`imported_layout_text`).
        "layout.import" | "report.existingTemplate" => {
            imported_layout_uses(id, params, &["\"ticks\"", "\"frame_scale\""], uses_section_scale)
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_section_scale)),
        _ => false,
    }
}

/// A profile with a highlighted stretch (#5194).
fn uses_profile_highlight(e: &rustgis_map::layout::Element) -> bool {
    matches!(&e.kind, rustgis_map::layout::ElementKind::Profile(p) if p.highlight.is_some())
}

/// A layout command that gives a profile a `highlight` (#5194), which an older reader ignores.
fn command_uses_profile_highlight(id: &str, params: &Value) -> bool {
    let marked = params.get("highlight").is_some_and(|v| !v.is_null());
    match id {
        "layout.addElement" => {
            marked && params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case("profile"))
        }
        "layout.update" => marked,
        // A layout file, read as each of these commands reads its own (`imported_layout_text`).
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"highlight\""], uses_profile_highlight),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_profile_highlight)),
        _ => false,
    }
}

/// A `layout.addElement` of a section line.
fn adds_section(id: &str, params: &Value) -> bool {
    id == "layout.addElement" && params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case("section"))
}

/// A layout command that gives a path section its vertices as `points` (#5194), which an older
/// reader refuses. (The section saved is a path as any other.)
fn command_uses_section_points(id: &str, params: &Value) -> bool {
    let given = |p: &Value| p.get("points").is_some_and(|v| !v.is_null());
    match id {
        "layout.addElement" => adds_section(id, params) && given(params),
        "layout.update" => params.get("section").is_some_and(given),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_section_points)),
        _ => false,
    }
}

/// The keys of `layout.update` only a profile reads (#2863 part 2), besides a `section` given as a
/// name, which a map frame takes as an object. A chart drawn as a range takes `min` too (#5314):
/// an update doesn't say which it changes, and a reader that knows the range knows the profile.
const PROFILE_ONLY_KEYS: &[&str] =
    &["band", "side", "gap", "thickness", "unit", "lineColor", "lineWidth", "guides", "min", "exaggeration", "fills", "highlight"];

/// A layout command that adds, changes or brings in a profile beside a map frame (#2863 part 2): an
/// older reader refuses the kind `profile` of `layout.addElement`, the keys of `layout.update` only
/// a profile reads, and the kind `Profile` of a layout file.
fn command_uses_profile(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" => params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case("profile")),
        "layout.update" => {
            PROFILE_ONLY_KEYS.iter().any(|k| params.get(*k).is_some_and(|v| !v.is_null()))
                || params.get("section").is_some_and(Value::is_string)
        }
        // A layout file, read as each of these commands reads its own (`imported_layout_text`).
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"Profile\""], |e| e.kind.is_profile()),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_profile)),
        _ => false,
    }
}

/// Whether an element is a bivariate key that writes its cells' shares (#5197).
fn has_bivariate_shares(e: &rustgis_map::layout::Element) -> bool {
    matches!(&e.kind, rustgis_map::layout::ElementKind::Bivariate(key) if key.shares)
}

/// A layout command that gives a bivariate key's `shares` (#5197), or brings in one that writes
/// them: an older reader refuses `shares` on a key, or draws the key without them.
fn command_uses_bivariate_shares(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => params.get("shares").is_some_and(|v| !v.is_null()),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"shares\""], has_bivariate_shares),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_bivariate_shares)),
        _ => false,
    }
}

/// Whether an element is the key of a layer drawn by two variables (#5197).
fn is_bivariate(e: &rustgis_map::layout::Element) -> bool {
    matches!(e.kind, rustgis_map::layout::ElementKind::Bivariate(_))
}

/// A layout command that adds, changes or brings in a bivariate key (#5197): an older reader
/// refuses the kind `bivariate` of `layout.addElement`, ignores the keys of `layout.update` only
/// such a key reads, and refuses the kind `Bivariate` of a layout file.
fn command_uses_bivariate(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" => params.get("kind").and_then(Value::as_str) == Some("bivariate"),
        "layout.update" => crate::cmd::layout::BIVARIATE_ONLY_KEYS.iter().any(|k| params.get(*k).is_some()),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"Bivariate\""], is_bivariate),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_bivariate)),
        _ => false,
    }
}

/// A `layout.page` command that gives the page a colour other than white (#2855), read as the
/// command reads it: an older reader ignores `color` and opens the page white. An imported layout
/// file that has one needs it too.
fn command_colours_the_page(id: &str, params: &Value) -> bool {
    match id {
        "layout.page" => crate::cmd::opaque_color(params, "color")
            .is_ok_and(|c| c.flatten().is_some_and(|c| c != rustgis_map::Rgba::rgb(0xFF, 0xFF, 0xFF))),
        "layout.import" | "report.existingTemplate" => imported_layout(id, params, &["\"paper\""]).is_some_and(|l| {
            let white = rustgis_map::Rgba::rgb(255, 255, 255);
            l.paper.map(|c| white.lerp(c.with_alpha(255), f64::from(c.a()) / 255.0)).is_some_and(|c| c != white)
        }),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_colours_the_page)),
        _ => false,
    }
}

/// A layout command that has a layout's `{date}` read day first (#3740): an older reader prints
/// it year first. `layout.page`'s `"date"`, or a publication written in a language that dates so.
fn command_dates_day_first(id: &str, params: &Value) -> bool {
    match id {
        "layout.page" => params.get("date").and_then(Value::as_str).is_some_and(|d| d.trim() == "dd/mm/yyyy"),
        "layout.publication" => {
            params.get("language").and_then(Value::as_str).and_then(crate::cmd::layout::SheetLanguage::of).is_some_and(|l| l.day_first)
        }
        "layout.import" | "report.existingTemplate" => {
            imported_layout(id, params, &["\"day_first_date\""]).is_some_and(|l| l.day_first_date)
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_dates_day_first)),
        _ => false,
    }
}

/// A saved `layout.publication` written in a language other than English (#3740): an older
/// reader ignores `language` and writes the sheet's words in English.
fn command_writes_publication_language(id: &str, params: &Value) -> bool {
    match id {
        "layout.publication" => params
            .get("language")
            .and_then(Value::as_str)
            .and_then(crate::cmd::layout::SheetLanguage::of)
            .is_some_and(|l| l != crate::cmd::layout::SheetLanguage::ENGLISH),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_writes_publication_language)),
        _ => false,
    }
}

/// A saved `layout.publication` that asks its main frame for a scale (#3739): an older reader
/// ignores `scale` and fits the extent at a round one.
fn command_gives_publication_scale(id: &str, params: &Value) -> bool {
    match id {
        "layout.publication" => params.get("scale").is_some_and(Value::is_number),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_gives_publication_scale)),
        _ => false,
    }
}

/// A saved `layout.publication` that draws its inset locator from another map (#3739): an older
/// reader ignores `locatorMap` and draws the active map's.
fn command_gives_publication_locator_map(id: &str, params: &Value) -> bool {
    match id {
        "layout.publication" => params.get("locatorMap").is_some_and(Value::is_string),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_gives_publication_locator_map)),
        _ => false,
    }
}

/// Explicit white has a separate capability because older commands clear it.
fn command_uses_white_blank_paper(id: &str, params: &Value) -> bool {
    command_sets_blank_paper(id, params, command_uses_white_blank_paper, true)
}

/// A `map.basemap` command that gives the blank basemap a paper colour other than white (#2532):
/// an older reader ignores `color` and draws white.
fn command_uses_blank_paper(id: &str, params: &Value) -> bool {
    command_sets_blank_paper(id, params, command_uses_blank_paper, false)
}

fn command_sets_blank_paper(id: &str, params: &Value, scan: fn(&str, &Value) -> bool, white: bool) -> bool {
    match id {
        "map.basemap" => {
            params
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| n.trim().eq_ignore_ascii_case("blank") || n.trim().eq_ignore_ascii_case("none"))
                && crate::cmd::opaque_color(params, "color")
                    .is_ok_and(|paper| paper.flatten().is_some_and(|color| (color == rustgis_map::Rgba::rgb(255, 255, 255)) == white))
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, scan)),
        _ => false,
    }
}

/// A layout command that gives an element a background: an older reader warns that it ignores
/// the key and makes the element without one. `null` only takes a background away, which an
/// older reader's elements never have.
fn command_uses_element_background(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => params.get("background").is_some_and(|b| !b.is_null()),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"background\""], |e| e.background.is_some()),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_element_background)),
        _ => false,
    }
}

/// A layout command that gives a legend, colorbar, table or chart an ink (#2257). Only an
/// imported layout's: an older reader refuses "color" on those elements in `layout.addElement`
/// and `layout.update`, so such a command fails there instead of losing the ink.
fn command_uses_element_ink(id: &str, params: &Value) -> bool {
    match id {
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"color\""], |e| e.kind.ink().is_some()),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_element_ink)),
        _ => false,
    }
}

/// Whether a layout element is a text that wraps to its box (#2346).
fn wraps(e: &rustgis_map::layout::Element) -> bool {
    matches!(e.kind, rustgis_map::layout::ElementKind::Text { wrap: true, .. })
}

/// A layout command that makes a text wrap (#2346): an older reader warns that it ignores
/// `wrap` and draws the text unwrapped. `"wrap": false` only keeps a text as an older reader's
/// texts always are.
fn command_uses_element_wrap(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => params.get("wrap").and_then(crate::cmd::bool_value) == Some(true),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"wrap\""], wraps),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_element_wrap)),
        _ => false,
    }
}

/// Whether a layout element is a text placed in the middle or at the bottom of its box, spaced
/// other than at the usual line spacing, or drawn in upper or lower case, once brought into range:
/// an older reader would draw it at the top, at the usual spacing and as typed.
fn text_blocks(e: &rustgis_map::layout::Element) -> bool {
    e.kind.text_uses_block()
}

/// A layout command that gives a text a block alignment, line spacing or case off its default:
/// an older reader ignores `valign`, `lineSpacing` and `case` and draws the text at the top, at
/// the usual spacing and as typed. Each is read on its own by the command's own reader
/// ([`crate::cmd::layout::text_block_settings`]), so the defaults (`"top"`, `1` or `"1"`, `"none"`,
/// in any case) and `null`, which leaves a text as it is, keep a text as an older reader draws it.
/// A value the command refuses on a text needs nothing either: the command changes nothing. The
/// keys are read here alone, so a block key given to another kind counts too, though its command
/// refuses it: an over-count that asks for the capability sooner, never a missing one. An
/// imported layout file requires it for such a text once its layout is read into range, so a name
/// it doesn't know or a spacing that isn't a number, read as the default, needs nothing.
fn command_uses_text_block(id: &str, params: &Value) -> bool {
    use rustgis_map::layout::{LINE_SPACING, TextCase, TextVAlign};
    match id {
        "layout.addElement" | "layout.update" => {
            let usual = (TextVAlign::Top, LINE_SPACING, TextCase::None);
            // Each key on its own, so one the command refuses doesn't hide another one set.
            ["valign", "lineSpacing", "case"].into_iter().any(|k| {
                let one = Value::Object(params.get(k).into_iter().map(|v| (k.to_string(), v.clone())).collect());
                crate::cmd::layout::text_block_settings(&one, usual).is_ok_and(|set| set != usual)
            })
        }
        "layout.import" | "report.existingTemplate" => {
            imported_layout_uses(id, params, &["\"valign\"", "\"line_spacing\"", "\"case\""], text_blocks)
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_text_block)),
        _ => false,
    }
}

/// A future reader must understand the boundary. Null clears it, leaving a rectangle.
fn command_flows_text(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => params.get("flowPolygon").is_some_and(|v| !v.is_null()),
        "layout.import" | "report.existingTemplate" => {
            imported_layout_if(id, params, |s| s.contains("flowPolygon") || may_hold_listed_text(s))
                .is_some_and(|l| l.elements.iter().any(|e| e.kind.flow_polygon().is_some()))
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_flows_text)),
        _ => false,
    }
}

/// Whether a layout element is a justified text (#5198): an older reader would ignore `justify`
/// and draw its lines at the left, unspread, and save it again without it.
fn justifies(e: &rustgis_map::layout::Element) -> bool {
    e.kind.text_justifies()
}

/// A layout command that justifies a text (#5198): `"align": "justify"`, in any case, which an
/// older reader refuses as an unknown alignment; any other alignment, or `null`, keeps a text as an
/// older reader draws it. The key is read here alone, so `"justify"` given to a kind that refuses
/// it counts too: an over-count that asks for the capability sooner, never a missing one.
fn command_justifies_text(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => {
            params.get("align").and_then(Value::as_str).is_some_and(|a| a.trim().eq_ignore_ascii_case("justify"))
        }
        // A text written as a list (`{"Text": ["…", 9, …, true]}`), which serde reads too, names
        // none of its fields, so a layout that may hold one is read whatever its keys.
        "layout.import" | "report.existingTemplate" => {
            imported_layout_if(id, params, |text| text.contains("\"justify\"") || may_hold_listed_text(text))
                .is_some_and(|l| l.elements.iter().any(justifies))
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_justifies_text)),
        _ => false,
    }
}

/// Whether a layout element is a text whose inline marks are read (#5198): an older reader would
/// ignore `markup`, draw the marks as typed, and save it again without it.
fn marks(e: &rustgis_map::layout::Element) -> bool {
    e.kind.text_reads_markup()
}

/// Whether a layout element is a text drawn as typed, its dynamic text not filled in (#5303): an
/// older reader would ignore `literal`, fill it in, and save it again without it.
fn literal(e: &rustgis_map::layout::Element) -> bool {
    e.kind.text_is_literal()
}

/// Whether a layout element is a line curved through points (#5199): an older reader would ignore
/// `points`, draw it straight, and save it again without them.
fn curves(e: &rustgis_map::layout::Element) -> bool {
    e.kind.line_curves()
}

/// A layout command that curves a line through points (#5199), which an older reader's `layout.update`
/// ignores. A map frame's `points` come with its `shape`, and `null` leaves a straight line.
fn command_curves_line(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => {
            // A section's `points` are its path's vertices, not a curve's (#5194).
            !adds_section(id, params)
                && params.get("shape").is_none_or(Value::is_null)
                && params.get("points").and_then(Value::as_array).is_some_and(|p| !p.is_empty())
        }
        // As in [`command_marks_text`], an element written as a list names none of its fields.
        "layout.import" | "report.existingTemplate" => {
            imported_layout_if(id, params, |text| text.contains("\"points\"") || text.contains("\"Line\""))
                .is_some_and(|l| l.elements.iter().any(curves))
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_curves_line)),
        _ => false,
    }
}

/// A layout command that has a text's marks read (#5198): `markup` on, as the command reads it,
/// which an older reader ignores and draws the marks as typed. `"markup": false` and `null` keep a
/// text as an older reader draws it.
fn command_marks_text(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => params.get("markup").and_then(crate::cmd::bool_value) == Some(true),
        // A text written as a list names none of its fields, as in [`command_justifies_text`].
        "layout.import" | "report.existingTemplate" => {
            imported_layout_if(id, params, |text| text.contains("\"markup\"") || may_hold_listed_text(text))
                .is_some_and(|l| l.elements.iter().any(marks))
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_marks_text)),
        _ => false,
    }
}

/// Whether a layout element is a text with a size mark that is read (#5198): a reader of its other
/// marks alone would draw `{size=…}` as typed.
fn sizes_parts(e: &rustgis_map::layout::Element) -> bool {
    e.kind.text_sizes_parts()
}

/// A layout command that may leave a text with a size mark that is read (#5198), as
/// [`command_marks_text`] is for `markup`. An update gives only a half of it at times: a text with
/// the mark, whose element may have its marks read already, or `markup`, whose element may hold the
/// mark already. Which element it is can be known only when it runs, so either counts.
fn command_sizes_text_parts(id: &str, params: &Value) -> bool {
    let text = || params.get("text").and_then(Value::as_str);
    let sized = || text().is_some_and(rustgis_map::layout::marks_size);
    let markup = || params.get("markup").and_then(crate::cmd::bool_value);
    match id {
        "layout.addElement" => markup() == Some(true) && sized(),
        "layout.update" if text().is_none() => markup() == Some(true),
        "layout.update" => markup() != Some(false) && sized(),
        "layout.import" | "report.existingTemplate" => {
            imported_layout_if(id, params, |text| text.contains("\"markup\"") || may_hold_listed_text(text))
                .is_some_and(|l| l.elements.iter().any(sizes_parts))
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_sizes_text_parts)),
        _ => false,
    }
}

/// A layout command that draws a text as typed (#5303): `literal` on, as the command reads it, as
/// [`command_marks_text`] is for `markup`.
fn command_keeps_text_literal(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => params.get("literal").and_then(crate::cmd::bool_value) == Some(true),
        "layout.import" | "report.existingTemplate" => {
            imported_layout_if(id, params, |text| text.contains("\"literal\"") || may_hold_listed_text(text))
                .is_some_and(|l| l.elements.iter().any(literal))
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_keeps_text_literal)),
        _ => false,
    }
}

/// Whether a layout's text may hold a text element written as a list of its fields' values in
/// order, `"Text": [`, which reads as one written with their names (#5198).
fn may_hold_listed_text(text: &str) -> bool {
    text.match_indices("\"Text\"").any(|(i, key)| {
        text.get(i + key.len()..)
            .and_then(|rest| rest.trim_start().strip_prefix(':'))
            .is_some_and(|rest| rest.trim_start().starts_with('['))
    })
}

/// Whether a layout element is a chart grouped, ordered, cut or gathered as an older reader's
/// can't be (#2487): it would draw a bar per feature, the 20 largest.
fn charts_data(e: &rustgis_map::layout::Element) -> bool {
    e.kind.chart_uses_data_options()
}

/// A layout command that groups, orders or cuts a chart, or gathers its rest in an Other bar:
/// an older reader warns that it ignores those keys and draws a bar per feature, the 20 largest.
/// One that gives the defaults, or takes a group away, keeps a chart as an older reader draws it;
/// a label given to `layout.update`, which an older reader's update doesn't take, needs it too.
fn command_uses_chart_data(id: &str, params: &Value) -> bool {
    use rustgis_map::layout::{CHART_BARS, ChartOrder};
    use rustgis_map::report::StatKind;
    match id {
        "layout.addElement" | "layout.update" => {
            let text = |k: &str| params.get(k).and_then(Value::as_str).map(str::trim);
            // An older reader's update takes no chart label: it would say nothing and keep the old.
            (id == "layout.update" && params.get("label").is_some_and(|v| !v.is_null()))
                || text("group").is_some_and(|g| !g.is_empty())
                || text("statistic").and_then(StatKind::from_code).is_some_and(|s| s != StatKind::default())
                || text("order").and_then(ChartOrder::from_code).is_some_and(|o| o != ChartOrder::default())
                || params.get("bars").and_then(Value::as_u64).is_some_and(|n| n != CHART_BARS as u64)
                || params.get("other").and_then(crate::cmd::bool_value) == Some(true)
        }
        "layout.import" | "report.existingTemplate" => {
            imported_layout_uses(id, params, &["\"group\"", "\"statistic\"", "\"order\"", "\"bars\"", "\"other\""], charts_data)
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_chart_data)),
        _ => false,
    }
}

fn charts_look(e: &rustgis_map::layout::Element) -> bool {
    e.kind.chart_uses_look_options()
}

/// A layout command that draws a chart as columns, writes its values or their decimals, gives it
/// its own title or none, a bar colour, or labels against its bars (#2487): an older reader
/// ignores those keys and draws bars running across in the default blue, with the title it is
/// given. A `layout.update`'s `title` and `orientation` may be a legend's or a colorbar's, which
/// it can't tell apart, so only the keys a chart alone takes are read there; the layout saved
/// with the chart requires it anyway. Keys at their defaults keep a chart as an older reader
/// draws it.
fn command_uses_chart_look(id: &str, params: &Value) -> bool {
    let text = |k: &str| params.get(k).and_then(Value::as_str).map(|t| t.trim().to_ascii_lowercase());
    let only_chart = || {
        params.get("values").and_then(crate::cmd::bool_value) == Some(true)
            || params.get("decimals").is_some_and(|d| d.is_u64())
            || params.get("barColor").is_some_and(|c| !c.is_null())
            || text("labelAlign").as_deref() == Some("right")
    };
    match id {
        "layout.addElement" => {
            text("kind").as_deref() == Some("chart")
                && (only_chart() || text("orientation").as_deref() == Some("vertical") || params.get("title").is_some_and(|t| !t.is_null()))
        }
        "layout.update" => only_chart(),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(
            id,
            params,
            &["\"orientation\"", "\"values\"", "\"decimals\"", "\"title\"", "\"bar_color\"", "\"label_align\""],
            charts_look,
        ),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_chart_look)),
        _ => false,
    }
}

fn charts_classes(e: &rustgis_map::layout::Element) -> bool {
    e.kind.chart_uses_classes()
}

/// A layout command that colours a chart's bars by its layer's classes (#2487 part 3): an older
/// reader ignores the key and draws every bar in the chart's bar colour. `false` keeps a chart
/// as an older reader draws it; only a chart takes the key, so a `layout.update` is read by it
/// alone.
fn command_uses_chart_classes(id: &str, params: &Value) -> bool {
    let classes = || params.get("classes").and_then(crate::cmd::bool_value) == Some(true);
    match id {
        "layout.addElement" => {
            params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case("chart")) && classes()
        }
        "layout.update" => classes(),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"classes\""], charts_classes),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_chart_classes)),
        _ => false,
    }
}

fn charts_stack(e: &rustgis_map::layout::Element) -> bool {
    e.kind.chart_uses_stack()
}

/// A layout command that stacks a chart's bars by a second field (#2487 part 3b): an older reader
/// ignores the key and draws each bar whole. `""` keeps a chart as an older reader draws it; only
/// a chart takes the key, so a `layout.update` is read by it alone.
fn command_uses_chart_stack(id: &str, params: &Value) -> bool {
    let stack = || params.get("stack").and_then(Value::as_str).is_some_and(|f| !f.trim().is_empty());
    match id {
        "layout.addElement" => {
            params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case("chart")) && stack()
        }
        "layout.update" => stack(),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"stack\""], charts_stack),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_chart_stack)),
        _ => false,
    }
}

/// Whether a layout element is a scale bar with details an older reader's can't draw: it would
/// draw a plain bar and save it again without them.
fn bar_details(e: &rustgis_map::layout::Element) -> bool {
    e.kind.scale_bar_uses_details()
}

/// A layout command that gives a scale bar a detail off its default: an older reader ignores the
/// keys and draws a plain bar. Giving the defaults, `"decimals": "auto"`, or `"unitLabel": null`
/// (the abbreviation an older reader's bar prints), keeps a bar as an older reader draws it.
fn command_uses_scale_bar_details(id: &str, params: &Value) -> bool {
    use rustgis_map::layout::{ScaleBarFit, ScaleLabelPosition, UnitLabelPosition};
    // A fixed number of decimals, 0 included, not "auto". A chart takes decimals too: a
    // `layout.addElement` says which kind it adds, but a `layout.update` doesn't say what it
    // changes, so a chart's decimals there require this as well, as a scale bar's require
    // `layout-chart-look`; the layout saved with the element requires what it holds anyway.
    let fixed_decimals = |id: &str| {
        crate::cmd::uint(params, "decimals").is_some()
            && (id == "layout.update"
                || params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case("scaleBar")))
    };
    match id {
        "layout.addElement" | "layout.update" => {
            let num = |k: &str| crate::cmd::f(params, k);
            let name = |k: &str| params.get(k).and_then(Value::as_str);
            num("subdivisions").is_some_and(|n| n >= 2.0)
                || num("divisionsBeforeZero").is_some_and(|n| n >= 1.0)
                || name("labelPosition").and_then(ScaleLabelPosition::from_name).is_some_and(|v| v != ScaleLabelPosition::default())
                || params.get("unitLabel").is_some_and(Value::is_string)
                || name("unitLabelPosition").and_then(UnitLabelPosition::from_name).is_some_and(|v| v != UnitLabelPosition::default())
                || fixed_decimals(id)
                || name("fit").and_then(ScaleBarFit::from_name).is_some_and(|v| v != ScaleBarFit::default())
        }
        "layout.import" | "report.existingTemplate" => imported_layout_uses(
            id,
            params,
            &[
                "\"subdivisions\"",
                "\"divisions_before_zero\"",
                "\"label_position\"",
                "\"unit_label\"",
                "\"unit_label_position\"",
                "\"decimals\"",
                "\"fit\"",
            ],
            bar_details,
        ),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_scale_bar_details)),
        _ => false,
    }
}

fn charts_facing(e: &rustgis_map::layout::Element) -> bool {
    e.kind.chart_uses_facing()
}

/// A layout command that mirrors a chart, gives it a fixed maximum or hides its labels (#2487
/// part 4): an older reader ignores those keys and draws the chart the usual way round, on its
/// bars' own scale, labelled. `false`, `null` and `"auto"` keep a chart as an older reader draws
/// it; only a chart takes the keys, so a `layout.update` is read by them alone.
fn command_uses_chart_facing(id: &str, params: &Value) -> bool {
    let facing = || {
        let on = |k: &str| params.get(k).and_then(crate::cmd::bool_value) == Some(true);
        on("mirror")
            || on("hideLabels")
            || params.get("max").and_then(Value::as_f64).and_then(|m| rustgis_map::layout::chart_max(Some(m))).is_some()
    };
    match id {
        "layout.addElement" => {
            params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case("chart")) && facing()
        }
        "layout.update" => facing(),
        "layout.import" | "report.existingTemplate" => {
            imported_layout_uses(id, params, &["\"mirror\"", "\"max\"", "\"hide_labels\""], charts_facing)
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_chart_facing)),
        _ => false,
    }
}

fn charts_outlined(e: &rustgis_map::layout::Element) -> bool {
    e.kind.chart_uses_outline()
}

/// A layout command that draws a line round a chart's bars (#2487 part 4b): an object without a
/// width (the outline's, or the 0.5 points it is first given) or with one above 0. Null, or a
/// width of 0, draws none, so it needs nothing.
fn command_uses_chart_outline(id: &str, params: &Value) -> bool {
    let outlined = || {
        // The width read as the command reads it, a number or a number in text.
        params.get("barOutline").filter(|o| o.is_object()).is_some_and(|o| match o.get("width") {
            None | Some(Value::Null) => true,
            Some(_) => crate::cmd::f(o, "width").is_some_and(|w| w > 0.0),
        })
    };
    match id {
        "layout.addElement" => {
            params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case("chart")) && outlined()
        }
        "layout.update" => outlined(),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"bar_outline\""], charts_outlined),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_chart_outline)),
        _ => false,
    }
}

fn charts_treemap(e: &rustgis_map::layout::Element) -> bool {
    e.kind.chart_uses_form(rustgis_map::layout::ChartForm::Treemap)
}

/// A layout command that draws a chart as a treemap (#2860): an older reader ignores the key and
/// draws its bars. `"bars"` keeps a chart as an older reader draws it.
fn command_uses_chart_treemap(id: &str, params: &Value) -> bool {
    command_uses_chart_form(rustgis_map::layout::ChartForm::Treemap, charts_treemap, command_uses_chart_treemap, id, params)
}

/// A layout command that draws a chart in `form` (#2860), as the commands read `"form"`; `charts`
/// says an element of an imported layout is a chart in that form, and `itself` reads a script's
/// commands. Only a chart takes the key, so a `layout.update` is read by it alone.
fn command_uses_chart_form(
    form: rustgis_map::layout::ChartForm,
    charts: fn(&rustgis_map::layout::Element) -> bool,
    itself: CommandCheck,
    id: &str,
    params: &Value,
) -> bool {
    let given = || params.get("form").and_then(Value::as_str).and_then(rustgis_map::layout::ChartForm::from_code) == Some(form);
    match id {
        "layout.addElement" => {
            params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case("chart")) && given()
        }
        "layout.update" => given(),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"form\""], charts),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, itself)),
        _ => false,
    }
}

fn charts_range(e: &rustgis_map::layout::Element) -> bool {
    e.kind.chart_uses_range()
}

/// A layout command that draws a chart as a range, or gives a chart a range's second field, end
/// colours or names, minimum or order by difference (#5314): an older reader ignores the keys, draws its bars and saves it again without
/// them. `"bars"`, `""`, `"auto"` and null keep a chart as an older reader draws it; only a chart
/// takes the keys, so a `layout.update` is read by them alone, but for `min`, which a profile takes
/// too: there it is a range's only beside one of the others, or on a chart its project already
/// requires it for.
fn command_uses_chart_range(id: &str, params: &Value) -> bool {
    use rustgis_map::layout::ChartOrder;
    let given = || {
        command_uses_chart_form(rustgis_map::layout::ChartForm::Range, charts_range, command_uses_chart_range, id, params)
            || params.get("field2").and_then(Value::as_str).is_some_and(|f| !f.trim().is_empty())
            || params.get("order").and_then(Value::as_str).and_then(ChartOrder::from_code) == Some(ChartOrder::Difference)
            || ["endColors", "endNames"].iter().any(|k| params.get(*k).is_some_and(|c| !c.is_null()))
    };
    match id {
        "layout.addElement" => {
            params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case("chart"))
                && (given() || params.get("min").is_some_and(Value::is_number))
        }
        "layout.update" => given(),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(
            id,
            params,
            &["\"form\"", "\"field2\"", "\"end_colors\"", "\"end_names\"", "\"min\"", "\"order\""],
            charts_range,
        ),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_chart_range)),
        _ => false,
    }
}

fn charts_percent(e: &rustgis_map::layout::Element) -> bool {
    e.kind.chart_uses_percent()
}

/// A layout command that writes a chart's values as shares of the whole (#2860 part 2): an older
/// reader ignores the key, writes the values themselves and saves the chart again without it.
/// `false` keeps a chart as an older reader draws it; only a chart takes the key, so a
/// `layout.update` is read by it alone.
fn command_uses_chart_percent(id: &str, params: &Value) -> bool {
    let on = || params.get("percent").and_then(crate::cmd::bool_value) == Some(true);
    match id {
        "layout.addElement" => params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case("chart")) && on(),
        "layout.update" => on(),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"percent\""], charts_percent),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_chart_percent)),
        _ => false,
    }
}

fn tables_with_a_look(e: &rustgis_map::layout::Element) -> bool {
    e.kind.table_uses_look()
}

/// A layout command that chooses a table's fields, sizes its text or leaves its header off
/// (#3409). An empty list of fields, the default size and a header need nothing on a new table; a
/// saved `layout.update` isn't told what it changes, so `fields` or `header` given require it
/// there. A `textSize` there needs `layout-text-size`, as any `layout.update` one does: a reader
/// with that but not this refuses it on a table.
fn command_uses_table_look(id: &str, params: &Value) -> bool {
    let given = |k: &str| params.get(k).is_some_and(|v| !v.is_null());
    match id {
        "layout.addElement" => {
            params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case("table"))
                && (params.get("fields").and_then(Value::as_array).is_some_and(|f| !f.is_empty())
                    || params.get("textSize").is_some_and(|v| !v.is_null() && v.as_f64() != Some(rustgis_map::layout::TABLE_TEXT_PT))
                    || params.get("header").and_then(crate::cmd::bool_value) == Some(false))
        }
        "layout.update" => given("fields") || given("header"),
        "layout.import" | "report.existingTemplate" => {
            imported_layout_uses(id, params, &["\"fields\"", "\"text_size\"", "\"header\""], tables_with_a_look)
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_table_look)),
        _ => false,
    }
}

fn tables_with_rows(e: &rustgis_map::layout::Element) -> bool {
    e.kind.table_uses_rows()
}

/// A layout command that sorts a table's rows or lists only the selected ones (#3409). No sort
/// and both switches off need nothing on a new table; a saved `layout.update` isn't told what it
/// changes, so any of the keys given requires it there, `"sort": null` aside.
fn command_uses_table_rows(id: &str, params: &Value) -> bool {
    let given = |k: &str| params.get(k).is_some_and(|v| !v.is_null());
    let on = |k: &str| params.get(k).and_then(crate::cmd::bool_value) == Some(true);
    match id {
        "layout.addElement" => {
            params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case("table"))
                && (given("sort") || on("descending") || on("selectedOnly"))
        }
        "layout.update" => given("sort") || given("descending") || given("selectedOnly"),
        "layout.import" | "report.existingTemplate" => {
            imported_layout_uses(id, params, &["\"sort\"", "\"descending\"", "\"selected_only\""], tables_with_rows)
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_table_rows)),
        _ => false,
    }
}

fn tables_in_frame(e: &rustgis_map::layout::Element) -> bool {
    e.kind.table_uses_in_frame()
}

/// A layout command that lists only what a table's frame shows (#3409). Off needs nothing on a new
/// table; a saved `layout.update` isn't told what it changes, so the key given requires it there.
fn command_uses_table_in_frame(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" => {
            params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case("table"))
                && params.get("inFrameOnly").and_then(crate::cmd::bool_value) == Some(true)
        }
        "layout.update" => params.get("inFrameOnly").is_some_and(|v| !v.is_null()),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"in_frame_only\""], tables_in_frame),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_table_in_frame)),
        _ => false,
    }
}

fn colorbars_with_labels(e: &rustgis_map::layout::Element) -> bool {
    e.kind.colorbar_uses_labels()
}

/// A layout command that sizes a colorbar's labels or chooses their decimals (#3437). A saved
/// `layout.update` isn't told what kind of element it changes: a `textSize` there needs
/// `layout-text-size` and a number of `decimals` `layout-scale-bar-details`, and a reader with
/// those but not this refuses either on a colorbar.
fn command_uses_colorbar_labels(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" => {
            params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case("colorbar"))
                && (params.get("textSize").is_some_and(|v| !v.is_null() && v.as_f64() != Some(rustgis_map::layout::COLORBAR_TEXT_PT))
                    || params
                        .get("decimals")
                        .is_some_and(|v| !v.is_null() && !v.as_str().is_some_and(|t| t.trim().eq_ignore_ascii_case("auto"))))
        }
        "layout.import" | "report.existingTemplate" => {
            imported_layout_uses(id, params, &["\"text_size\"", "\"decimals\""], colorbars_with_labels)
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_colorbar_labels)),
        _ => false,
    }
}

fn north_arrows_with_font(e: &rustgis_map::layout::Element) -> bool {
    e.kind.north_arrow_uses_font()
}

/// A layout command that gives a north arrow a font (#3467). A saved `layout.update` isn't told
/// what kind of element it changes (a text takes a font too), so it requires nothing here on
/// purpose: a reader without this refuses a font on a north arrow when the step runs.
fn command_uses_north_arrow_font(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" => adds_with_font(params, "northArrow"),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"font"], north_arrows_with_font),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_north_arrow_font)),
        _ => false,
    }
}

fn scale_bars_with_font(e: &rustgis_map::layout::Element) -> bool {
    e.kind.scale_bar_uses_font()
}

/// A layout command that gives a scale bar a font (#3468), read as
/// [`command_uses_north_arrow_font`] reads a north arrow's.
fn command_uses_scale_bar_font(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" => adds_with_font(params, "scaleBar"),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"font"], scale_bars_with_font),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_scale_bar_font)),
        _ => false,
    }
}

fn legends_with_font(e: &rustgis_map::layout::Element) -> bool {
    e.kind.legend_uses_font()
}

/// A layout command that gives a legend a font (#3639), read as
/// [`command_uses_north_arrow_font`] reads a north arrow's.
fn command_uses_legend_font(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" => adds_with_font(params, "legend"),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"font"], legends_with_font),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_font)),
        _ => false,
    }
}

fn legends_with_styles(e: &rustgis_map::layout::Element) -> bool {
    e.kind.legend_uses_styles()
}

fn legends_with_sized_levels(e: &rustgis_map::layout::Element) -> bool {
    e.kind.legend_uses_level_size()
}

/// A layout command that gives a level of a legend's texts a size (#3676): a reader that knows
/// only their weight and colour ignores it, and saves the legend again without.
fn command_uses_legend_level_size(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => crate::cmd::layout::legend_styles_param(params, Default::default())
            .is_ok_and(|s| [s.title, s.layer, s.label].iter().any(|l| l.size.is_some())),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"styles\""], legends_with_sized_levels),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_level_size)),
        _ => false,
    }
}

/// A layout command that gives a level of a legend's texts a weight or a colour (#3676): an older
/// reader ignores the keys, and saves the legend again without them. `null` asks for what it draws.
fn command_uses_legend_level_style(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => {
            crate::cmd::layout::legend_styles_param(params, Default::default()).is_ok_and(|s| s != Default::default())
        }
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"styles\""], legends_with_styles),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_level_style)),
        _ => false,
    }
}

fn scale_bars_with_halo(e: &rustgis_map::layout::Element) -> bool {
    e.kind.scale_bar_uses_halo()
}

/// A layout command that turns a scale bar's halo on (#3633), read as
/// [`command_uses_north_arrow_font`] reads a north arrow's font.
fn command_uses_scale_bar_halo(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" => adds_with_halo(params, "scaleBar"),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"halo"], scale_bars_with_halo),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_scale_bar_halo)),
        _ => false,
    }
}

fn scale_bars_with_division_value(e: &rustgis_map::layout::Element) -> bool {
    e.kind.scale_bar_uses_division_value()
}

/// A layout command that asks a scale bar for a division's length (#3741): an older reader
/// fits another bar to its box. A `layout.update` doesn't say what it changes, but only a scale
/// bar takes the key.
fn command_uses_scale_bar_division_value(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => params.get("divisionValue").is_some_and(Value::is_number),
        "layout.publication" => params.get("scaleBar").and_then(|b| b.get("divisionValue")).is_some_and(Value::is_number),
        "layout.import" | "report.existingTemplate" => {
            imported_layout_uses(id, params, &["\"division_value\""], scale_bars_with_division_value)
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_scale_bar_division_value)),
        _ => false,
    }
}

fn north_arrows_with_halo(e: &rustgis_map::layout::Element) -> bool {
    e.kind.north_arrow_uses_halo()
}

/// A layout command that turns a north arrow's halo on (#3645), read as
/// [`command_uses_north_arrow_font`] reads its font.
fn command_uses_north_arrow_halo(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" => adds_with_halo(params, "northArrow"),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"halo"], north_arrows_with_halo),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_north_arrow_halo)),
        _ => false,
    }
}

/// [`ElementKind::north_arrow_uses_svg`] as the `fn(&Element) -> bool` an imported layout is checked with.
fn north_arrows_with_svg(e: &rustgis_map::layout::Element) -> bool {
    e.kind.north_arrow_uses_svg()
}

/// Whether a `layout.addElement` of a north arrow gives it an SVG, by its text or a file.
fn adds_with_svg(params: &Value) -> bool {
    // Exactly as `layout.addElement` reads it: another spelling is refused there.
    params.get("kind").and_then(Value::as_str) == Some("northArrow")
        && ["svg", "path"].iter().any(|k| params.get(k).and_then(Value::as_str).is_some_and(|v| !v.trim().is_empty()))
}

/// A layout command that gives a north arrow an SVG (#4308), read as
/// [`command_uses_north_arrow_font`] reads its font, and a saved `layout.update` with an `svg`
/// text too: only a north arrow takes one, and an older reader would apply the rest of its keys and
/// leave the built-in arrow. On `layout.update` a `path` doesn't say what kind of element it
/// changes, so it requires nothing; `layout.addElement` names the kind, so its `path` does.
fn command_uses_north_arrow_svg(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" => adds_with_svg(params),
        "layout.update" => params.get("svg").and_then(Value::as_str).is_some_and(|v| !v.trim().is_empty()),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"svg"], north_arrows_with_svg),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_north_arrow_svg)),
        _ => false,
    }
}

fn texts_with_halo(e: &rustgis_map::layout::Element) -> bool {
    e.kind.text_uses_halo()
}

/// A layout command that turns a text's halo on (#3690), read as
/// [`command_uses_north_arrow_font`] reads a north arrow's font.
fn command_uses_text_halo(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" => adds_with_halo(params, "text") || adds_with_halo(params, "dynamicText"),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"halo"], texts_with_halo),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_text_halo)),
        _ => false,
    }
}

fn texts_with_outline(e: &rustgis_map::layout::Element) -> bool {
    e.kind.text_uses_outline()
}

/// A layout command that gives a text an outline or takes its fill away (#3459), read as
/// [`command_uses_north_arrow_font`] reads a north arrow's font.
fn command_uses_text_outline(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" => {
            let text = params
                .get("kind")
                .and_then(Value::as_str)
                .is_some_and(|k| ["text", "dynamicText"].iter().any(|t| k.trim().eq_ignore_ascii_case(t)));
            let hollow = params.get("fill").and_then(Value::as_str).and_then(rustgis_map::layout::TextFill::from_name)
                == Some(rustgis_map::layout::TextFill::None);
            text && (params.get("outline").is_some_and(|o| !o.is_null()) || hollow)
        }
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"outline"], texts_with_outline),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_text_outline)),
        _ => false,
    }
}

fn texts_with_hatch(e: &rustgis_map::layout::Element) -> bool {
    e.kind.text_uses_hatch()
}

/// A layout command that hatches a text's letters (#3459), read as
/// [`command_uses_north_arrow_font`] reads a north arrow's font.
fn command_uses_text_hatch(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" => {
            let text = params
                .get("kind")
                .and_then(Value::as_str)
                .is_some_and(|k| ["text", "dynamicText"].iter().any(|t| k.trim().eq_ignore_ascii_case(t)));
            let hatched = match params.get("fill") {
                Some(Value::Object(fill)) => fill.contains_key("hatch"),
                Some(Value::String(name)) => {
                    matches!(rustgis_map::layout::TextFill::from_name(name), Some(rustgis_map::layout::TextFill::Hatch(_)))
                }
                _ => false,
            };
            text && hatched
        }
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"fill"], texts_with_hatch),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_text_hatch)),
        _ => false,
    }
}

fn legends_with_halo(e: &rustgis_map::layout::Element) -> bool {
    e.kind.legend_uses_halo()
}

/// A layout command that turns a legend's halo on (#3722), read as
/// [`command_uses_north_arrow_font`] reads a north arrow's font.
fn command_uses_legend_halo(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" => adds_with_halo(params, "legend"),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"halo"], legends_with_halo),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_legend_halo)),
        _ => false,
    }
}

/// Whether a layout command anchors an element to a place on a map frame (#3925): an older reader
/// warns that it ignores the key and draws the element at the box it was saved with, a `layout.update`
/// too, as for a background. `null` only takes an anchor away, which an older reader's elements
/// never have.
fn command_anchors_element(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => params.get("anchor").is_some_and(Value::is_object),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"anchor\""], |e| e.anchor.is_some()),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_anchors_element)),
        _ => false,
    }
}

/// Whether a command gives a layout element a soft shadow (#3458): an older reader draws it without.
fn command_shadows_element(id: &str, params: &Value) -> bool {
    match id {
        "layout.update" | "layout.addElement" => params.get("shadow").is_some_and(Value::is_object),
        // Only an element that casts one keeps it: on another the read drops it (`Layout::clamp`).
        "layout.import" | "report.existingTemplate" => {
            imported_layout_uses(id, params, &["\"shadow\""], |e| e.shadow.is_some() && e.casts_shadow())
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_shadows_element)),
        _ => false,
    }
}

/// Whether a layout element is a picture cut to a shape (#5200), or one that keeps a rounded
/// clip's radius while it is a rectangle: an older reader would draw it whole in its box and save
/// it again without its shape or its radius.
fn clipped_pictures(e: &rustgis_map::layout::Element) -> bool {
    e.kind.picture_clip().is_some_and(|(clip, radius)| clip != rustgis_map::layout::PictureClip::Rectangle || radius > 0.0)
}

/// Whether a command cuts a picture to a shape (#5200): a `clip` given to `layout.addElement` or
/// `layout.update` (only a picture takes one; an older reader may not refuse it) other than
/// "rectangle" alone, which draws as before, or a layout brought in with a cut picture.
fn command_clips_picture(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" | "layout.update" => params.get("clip").filter(|v| !v.is_null()).is_some_and(|clip| {
            let rectangle = clip.as_str().is_some_and(|c| c.trim().eq_ignore_ascii_case("rectangle"));
            !rectangle || params.get("radius").is_some_and(|r| !r.is_null())
        }),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"clip\"", "\"radius\""], clipped_pictures),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_clips_picture)),
        _ => false,
    }
}

/// Whether a layout element is an ellipse with a soft shadow (#3458): a reader whose rectangles
/// alone cast one would drop it.
fn ellipse_shadow(e: &rustgis_map::layout::Element) -> bool {
    e.shadow.is_some() && matches!(e.kind, rustgis_map::layout::ElementKind::Ellipse { .. })
}

/// Whether a command brings in a layout with a shadowed ellipse (#3458). A saved `layout.update`
/// can't tell an ellipse, and needs none: a reader that knows shadows on rectangles alone refuses
/// it there, saying so, rather than dropping it.
fn command_shadows_ellipse(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" => {
            params.get("shadow").is_some_and(Value::is_object)
                && params.get("kind").and_then(Value::as_str).is_some_and(|k| matches!(k, "ellipse" | "circle"))
        }
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"shadow\""], ellipse_shadow),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_shadows_ellipse)),
        _ => false,
    }
}

/// Whether a layout element is a map frame, a picture or a text with a background, with a soft
/// shadow (#3458): a reader whose rectangles and ellipses alone cast one would drop it.
fn frame_picture_text_shadow(e: &rustgis_map::layout::Element) -> bool {
    e.shadow.is_some()
        && e.casts_shadow()
        && !matches!(e.kind, rustgis_map::layout::ElementKind::Rectangle { .. } | rustgis_map::layout::ElementKind::Ellipse { .. })
}

/// Whether a command gives a shadow to a map frame, a picture or a text with a background (#3458).
/// A saved `layout.update` can't tell the kind, and needs none: a reader whose rectangles and
/// ellipses alone cast one refuses it there, saying so, rather than dropping it.
fn command_shadows_frame_picture_text(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" => {
            params.get("shadow").is_some_and(Value::is_object)
                && params.get("kind").and_then(Value::as_str).is_some_and(|k| matches!(k, "picture" | "text" | "dynamicText"))
        }
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"shadow\""], frame_picture_text_shadow),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_shadows_frame_picture_text)),
        _ => false,
    }
}

/// Whether a layout element other than a text is turned: an older reader would draw it upright.
fn turned_elements(e: &rustgis_map::layout::Element) -> bool {
    use rustgis_map::layout::ElementKind;
    e.rotation != 0.0 && e.kind.takes_rotation() && !matches!(e.kind, ElementKind::Text { .. })
}

/// A layout command that turns an element other than a text, read as
/// [`command_uses_north_arrow_font`] reads a north arrow's font.
fn command_uses_element_rotation(id: &str, params: &Value) -> bool {
    match id {
        "layout.addElement" => {
            let text = params
                .get("kind")
                .and_then(Value::as_str)
                .is_some_and(|k| ["text", "dynamicText"].iter().any(|t| k.trim().eq_ignore_ascii_case(t)));
            !text && crate::cmd::f(params, "rotation").is_some_and(|v| rustgis_map::layout::rotation(v) != 0.0)
        }
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"rotation\""], turned_elements),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_element_rotation)),
        _ => false,
    }
}

fn grids_with_halo(e: &rustgis_map::layout::Element) -> bool {
    e.kind.grid_uses_halo()
}

/// A layout command that gives a grid's halo (`halo`, `haloColor` or `haloWidth`, in a grid's own
/// keys or a `"grid"` object): an older reader refuses or ignores them and draws the usual white
/// border. Any value but `null` counts, the usual one too, which an older reader doesn't read
/// either.
fn command_uses_grid_halo(id: &str, params: &Value) -> bool {
    let gives = |p: &Value| crate::cmd::layout::HALO_KEYS.iter().any(|k| p.get(k).is_some_and(|v| !v.is_null()));
    match id {
        "layout.addElement" => {
            params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case("grid")) && gives(params)
        }
        "layout.update" | "layout.publication" => params.get("grid").is_some_and(gives),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"halo"], grids_with_halo),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_grid_halo)),
        _ => false,
    }
}

fn grids_with_step_y(e: &rustgis_map::layout::Element) -> bool {
    e.kind.grid_has_step_y()
}

/// A layout command that gives a grid a step across (`stepY`, in a grid's own keys or a `"grid"`
/// object): an older reader ignores or refuses it and draws one step both ways. Any value but
/// `null` counts, 0 too, which an older reader doesn't read either.
fn command_gives_grid_step_y(id: &str, params: &Value) -> bool {
    let gives = |p: &Value| p.get("stepY").is_some_and(|v| !v.is_null());
    match id {
        "layout.addElement" => {
            // (Even with "off": an older reader refuses an unknown key before it reads that.)
            params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case("grid")) && gives(params)
        }
        "layout.update" | "layout.publication" => params.get("grid").is_some_and(gives),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"step_y"], grids_with_step_y),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_gives_grid_step_y)),
        _ => false,
    }
}

/// Whether the frame holds anything in `grids`, which an older reader doesn't have: also a text
/// whose only grid is there (`grid` absent), as the project reads it into `grid` on load.
fn several_grids(e: &rustgis_map::layout::Element) -> bool {
    matches!(&e.kind, rustgis_map::layout::ElementKind::MapFrame { grids, .. } if !grids.is_empty())
}

/// A layout command that names a grid by `index` (in a grid's own keys or a `"grid"` object): an
/// older reader refuses it, or changes the only grid it has. Any value but `null` counts.
fn command_gives_grid_index(id: &str, params: &Value) -> bool {
    let gives = |p: &Value| p.get("index").is_some_and(|v| !v.is_null());
    match id {
        "layout.addElement" => {
            params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case("grid")) && gives(params)
        }
        "layout.update" => params.get("grid").is_some_and(gives),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"grids\""], several_grids),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_gives_grid_index)),
        _ => false,
    }
}

fn grids_with_labels_outside(e: &rustgis_map::layout::Element) -> bool {
    e.kind.grid_has_outside_position()
}

/// A layout command that puts a grid's labels outside its frame (`labelPosition`, in a grid's own
/// keys or a `"grid"` object): an older reader draws them inside.
fn command_puts_grid_labels_outside(id: &str, params: &Value) -> bool {
    let outside = |p: &Value| {
        p.get("labelPosition").and_then(Value::as_str).and_then(rustgis_map::layout::LabelPosition::from_name)
            == Some(rustgis_map::layout::LabelPosition::Outside)
    };
    match id {
        "layout.addElement" => {
            params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case("grid"))
                && params.get("off").and_then(crate::cmd::bool_value) != Some(true)
                && outside(params)
        }
        "layout.update" | "layout.publication" => params.get("grid").is_some_and(outside),
        "layout.import" | "report.existingTemplate" => imported_layout_uses(id, params, &["\"label_position"], grids_with_labels_outside),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_puts_grid_labels_outside)),
        _ => false,
    }
}

/// Whether a `layout.addElement` of a `kind` element turns its halo on.
fn adds_with_halo(params: &Value, kind: &str) -> bool {
    params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case(kind))
        && params.get("halo").and_then(Value::as_bool) == Some(true)
}

/// Whether a `layout.addElement` of a `kind` element gives it a family other than the sans.
fn adds_with_font(params: &Value, kind: &str) -> bool {
    params.get("kind").and_then(Value::as_str).is_some_and(|k| k.trim().eq_ignore_ascii_case(kind))
        && params
            .get("font")
            .and_then(Value::as_str)
            .is_some_and(|f| rustgis_map::layout::FontFamily::from_name(f.trim()) != Some(rustgis_map::layout::FontFamily::Sans))
}

/// Whether a command carries its layout inline with an element `uses`, as `layout.import` and
/// `report.existingTemplate` do: an older reader reads it without the keys it doesn't know. One
/// read from a `"path"` is a layout file, whose own header requires what it uses (#2277). Every
/// save asks, so a text with none of the feature's `keys` (a saved layout writes them only when
/// set) isn't read through, unless it has a backslash: JSON may spell a key with escapes
/// (`"\u0063olor"`). It is read once, whatever its keys.
fn imported_layout_uses(id: &str, params: &Value, keys: &[&str], uses: fn(&rustgis_map::layout::Element) -> bool) -> bool {
    imported_layout(id, params, keys).is_some_and(|l| l.elements.iter().any(uses))
}

/// The layout the command `id` carries inline, read only when its text names one of `keys` (or
/// escapes, which could hide one). One the command refuses is no layout. During a capability walk,
/// both decoded inline `data` and the parsed layout are shared across predicates and bounded by
/// `OpenedReads`.
fn imported_layout(id: &str, params: &Value, keys: &[&str]) -> Option<Rc<rustgis_map::layout::Layout>> {
    imported_layout_if(id, params, |text| keys.iter().any(|key| text.contains(key)))
}

/// [`imported_layout`], read when `named` finds what the feature needs in its text.
fn imported_layout_if(id: &str, params: &Value, named: impl Fn(&str) -> bool) -> Option<Rc<rustgis_map::layout::Layout>> {
    let (cache_key, text) = imported_layout_text(id, params)?;
    if text.len() as u64 > crate::cmd::layout::MAX_LAYOUT {
        return None;
    }
    if !(named(&text) || may_hide_a_key(&text)) {
        return None;
    }
    if let Some(ref digest) = cache_key
        && let Some(cached) = INLINE_WALK
            .with(|cell| cell.borrow().as_ref().and_then(|state| state.step_cache.get(digest)).and_then(|entry| entry.layout.clone()))
    {
        return cached;
    }
    let parsed = serde_json::from_str::<rustgis_map::layout::Layout>(&text).ok().map(Rc::new);
    if let Some(digest) = cache_key {
        INLINE_WALK.with(|cell| {
            if let Some(state) = cell.borrow_mut().as_mut()
                && let Some(entry) = state.step_cache.get_mut(&digest)
            {
                entry.layout = Some(parsed.clone());
            }
        });
    }
    parsed
}

/// The layout text the command `id` imports, read as that command reads it (#3496). Inside a
/// capability walk, inline `data` is decoded once per step and charged against `OpenedReads`.
fn imported_layout_text<'a>(id: &str, params: &'a Value) -> Option<(Option<String>, InlineText<'a>)> {
    match id {
        // Import Layout reads `text` only, never `data`; a `path` names a file this doesn't open.
        "layout.import" => crate::cmd::ps(params, "text").map(|t| (None, InlineText::Borrowed(t))),
        // Existing Template adds a layout it is given by name, reading no file.
        "report.existingTemplate" if crate::cmd::ps(params, "layout").is_some() => None,
        _ => walk_inline_text(params),
    }
}

const MODEL_LAYER_LISTS: &str = "model-layer-lists";

fn wired_lists<'a>(
    inputs: impl Iterator<Item = (&'a str, &'a str)>,
    tools: impl Iterator<Item = (&'a str, &'a str)>,
    edges: impl Iterator<Item = (&'a str, &'a str, &'a str)>,
) -> bool {
    let names: std::collections::HashSet<_> = inputs.filter(|(_, name)| name.contains(';')).map(|(id, _)| id).collect();
    // A tool can derive its output name from a layer (Buffer), an explicit
    // output parameter or data only known at run time. Treat any tool result
    // entering a list port as one name, regardless of the length of the chain.
    let mut by_id = HashMap::new();
    for (id, tool) in tools {
        by_id.entry(id).or_insert(tool);
    }
    edges
        .filter(|(from, _, _)| names.contains(from) || by_id.contains_key(from))
        .any(|(_, to, port)| by_id.get(to).is_some_and(|tool| crate::model::is_list_port(tool, port)))
}

fn graph_needs_layer_lists(graph: &ModelGraph) -> bool {
    wired_lists(
        graph.nodes.iter().filter(|n| n.kind == ModelNodeKind::Input).filter_map(|n| Some((n.id.as_str(), n.layer.as_deref()?))),
        graph.nodes.iter().filter(|n| n.kind == ModelNodeKind::Tool).filter_map(|n| Some((n.id.as_str(), n.tool.as_deref()?))),
        graph.edges.iter().map(|e| (e.from.as_str(), e.to.as_str(), e.to_port.as_str())),
    )
}

fn command_needs_layer_lists(id: &str, params: &Value) -> bool {
    if id == "script.run" {
        return params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_needs_layer_lists));
    }
    if id == "model.new" && inline_steps_uses(params, &step_needs_layer_lists) {
        return true;
    }
    if matches!(id, "model.run" | "model.new" | "model.save")
        && let Some(graph) = params.get("graph")
    {
        return crate::model::graph_from_json(graph).is_ok_and(|g| graph_needs_layer_lists(&g));
    }
    false
}

fn model_needs_layer_lists(steps: &[ModelStep], graph: Option<&ModelGraph>) -> bool {
    steps.iter().any(|step| step_needs_layer_lists(&step.tool, &step.params)) || graph.is_some_and(graph_needs_layer_lists)
}

/// Require only executable payloads being saved: graph files omit steps, web tools omit graphs.
pub(crate) fn model_capabilities(steps: &[ModelStep], graph: Option<&ModelGraph>) -> Vec<&'static str> {
    let reads = OpenedReads::default();
    let inline = InlineWalkGuard::enter(&reads);
    let mut found = vec![false; COMMAND_CAPABILITIES.len()];
    let opened = RefCell::new(Vec::new());
    let mut check = |id: &str, params: &Value| {
        for (hit, &(_, uses)) in found.iter_mut().zip(COMMAND_CAPABILITIES) {
            if !*hit && uses(id, params) {
                *hit = true;
            }
        }
        inline.sync_and_clear(&reads);
        collect_opened_project(&opened, &reads, 0, id, params);
        inline.sync_remaining_from(&reads);
    };
    for step in steps {
        check(&step.tool, &step.params);
    }
    if let Some(graph) = graph {
        for node in &graph.nodes {
            if node.kind == ModelNodeKind::Tool {
                check(node.tool.as_deref().unwrap_or(""), &node.params);
            }
        }
    }
    let mut required: Vec<&'static str> =
        COMMAND_CAPABILITIES.iter().zip(found).filter_map(|(&(name, _), hit)| hit.then_some(name)).collect();
    if model_needs_layer_lists(steps, graph) && !required.contains(&MODEL_LAYER_LISTS) {
        required.push(MODEL_LAYER_LISTS);
    }
    merge_opened(&mut required, opened);
    inline.finish(&reads, &mut required);
    required
}

/// Traverse executable model nodes with the same predicate used for project commands.
fn model_uses(steps: &[ModelStep], graph: Option<&ModelGraph>, uses: &impl Fn(&str, &Value) -> bool) -> bool {
    steps.iter().any(|s| uses(&s.tool, &s.params))
        || graph.is_some_and(|g| g.nodes.iter().any(|n| n.kind == ModelNodeKind::Tool && uses(n.tool.as_deref().unwrap_or(""), &n.params)))
}

/// Inspect known command parameters, not arbitrary data that happens to contain unit names.
fn command_uses_percent_slope(id: &str, params: &serde_json::Value) -> bool {
    let percent = |p: &serde_json::Value| {
        p.get("function").and_then(serde_json::Value::as_str) == Some("slope")
            && p.get("units").and_then(serde_json::Value::as_str) == Some("percent")
    };
    match id {
        "raster.function" => percent(params),
        "raster.functionChain" => params.get("steps").and_then(serde_json::Value::as_array).is_some_and(|steps| steps.iter().any(percent)),
        "script.run" => {
            params.get("script").and_then(serde_json::Value::as_str).is_some_and(|s| script_uses(s, command_uses_percent_slope))
        }
        _ => false,
    }
}

/// A saved `raster.function` or `raster.functionChain` terrain step with `"method": "ground"`
/// (#4255): an older reader ignores `method` and computes planar cell sizes.
fn command_uses_terrain_method(id: &str, params: &serde_json::Value) -> bool {
    let ground = |p: &serde_json::Value| {
        matches!(p.get("function").and_then(serde_json::Value::as_str), Some("slope" | "aspect" | "hillshade"))
            && p.get("method").and_then(serde_json::Value::as_str).is_some_and(|m| m.eq_ignore_ascii_case("ground"))
    };
    match id {
        "raster.function" => ground(params),
        "raster.functionChain" => params.get("steps").and_then(serde_json::Value::as_array).is_some_and(|steps| steps.iter().any(ground)),
        "script.run" => {
            params.get("script").and_then(serde_json::Value::as_str).is_some_and(|s| script_uses(s, command_uses_terrain_method))
        }
        _ => false,
    }
}

/// A saved `raster.function` or `raster.functionChain` terrain step whose `computeEdges`
/// evaluates to false (#5520): an older reader ignores `computeEdges` and computes the clamped
/// or centre-filled edges. Uses [`crate::cmd::bool_param_value`] so it matches `cmd::b`.
fn command_uses_terrain_edges(id: &str, params: &serde_json::Value) -> bool {
    let empty = |p: &serde_json::Value| {
        matches!(p.get("function").and_then(serde_json::Value::as_str), Some("slope" | "aspect" | "hillshade"))
            && p.get("computeEdges").and_then(crate::cmd::bool_param_value) == Some(false)
    };
    match id {
        "raster.function" => empty(params),
        "raster.functionChain" => params.get("steps").and_then(serde_json::Value::as_array).is_some_and(|steps| steps.iter().any(empty)),
        "script.run" => {
            params.get("script").and_then(serde_json::Value::as_str).is_some_and(|s| script_uses(s, command_uses_terrain_edges))
        }
        _ => false,
    }
}

/// Blank and km² unit choices need no capability.
fn command_uses_tabulate_unit(id: &str, params: &Value) -> bool {
    tabulate_uses(id, params, |p| {
        p.get("areaUnit").and_then(Value::as_str).map(str::trim).is_some_and(|u| !u.is_empty() && !u.eq_ignore_ascii_case("km2"))
    })
}

/// Only a run that requests zero rows needs the capability. Tool booleans also accept text.
fn command_uses_tabulate_empty_zones(id: &str, params: &Value) -> bool {
    tabulate_uses(id, params, |p| match p.get("includeEmptyZones") {
        Some(Value::Bool(on)) => *on,
        Some(Value::String(on)) => on.trim().eq_ignore_ascii_case("true"),
        _ => false,
    })
}

/// Tests Tabulate Intersection parameters in executable commands, including nested envelopes.
fn tabulate_uses(id: &str, params: &Value, uses: fn(&Value) -> bool) -> bool {
    tool_uses(&["tabulateIntersection"], id, params, uses)
}

/// Generate Tessellation and Aggregate Points to Grid were A5's tools, and keep A5's ids: an
/// older reader would leave out a `system` other than A5's and make A5 cells, warning only that
/// it ignored the key. Blank or `A5` needs nothing, by the tools' own rule (`System::is_a5`).
fn command_uses_dggs_system(id: &str, params: &Value) -> bool {
    tool_uses(&["a5Grid", "a5Aggregate"], id, params, |p| match p.get("system") {
        None | Some(Value::Null) => false,
        Some(Value::String(s)) => !rustgis_analysis::dggs::System::is_a5(s),
        Some(_) => true,
    })
}

/// An older exporter would ignore the format and write PNG tiles instead.
fn command_uses_raster_pmtiles_format(id: &str, params: &Value) -> bool {
    tool_uses(&["rasterToPmtiles"], id, params, |p| match p.get("format") {
        None | Some(Value::Null) => false,
        Some(Value::String(s)) => !s.trim().is_empty() && !s.trim().eq_ignore_ascii_case("PNG"),
        Some(_) => true,
    })
}

/// Whether a saved command runs one of `tools` with parameters `uses` matches: as a tool step,
/// through `gp.run` or `gp.batch`, or in a script.
fn tool_uses(tools: &[&str], id: &str, params: &Value, uses: fn(&Value) -> bool) -> bool {
    let named = |t: Option<&str>| t.is_some_and(|t| tools.contains(&t));
    if named(crate::cmd::gp::tool_id(id)) {
        return uses(params);
    }
    let tool = named(params.get("tool").and_then(Value::as_str).and_then(crate::cmd::gp::tool_id));
    match id {
        "gp.run" if tool => crate::parameters::params_envelope(params.get("params")).is_ok_and(|p| uses(&p)),
        // Batch ignores non-object shared params; older tools refuse unknown binding parameters.
        "gp.batch" if tool => params.get("params").filter(|p| p.is_object()).is_some_and(uses),
        "script.run" => {
            params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, |id, params| tool_uses(tools, id, params, uses)))
        }
        _ => false,
    }
}

/// `layer.marker`, a line stroke's markers or a dot fill given an image: an older reader would
/// leave its `image` out and keep the marker it had, or refuse `"image"` as a mark.
fn command_uses_picture_marker(id: &str, params: &Value) -> bool {
    command_sets_marker_image(id, params, |_| true)
}

/// [`command_uses_picture_marker`] with an SVG (#2266 part E1b): a reader of PNG and JPEG markers
/// only would refuse the command.
fn command_uses_svg_marker(id: &str, params: &Value) -> bool {
    command_sets_marker_image(id, params, rustgis_render::picture_marker_is_svg)
}

/// Whether command `id` gives a marker an image (base64) that `image` holds true for.
fn command_sets_marker_image(id: &str, params: &Value, image: fn(&str) -> bool) -> bool {
    let any = |list: &str, at: fn(&Value) -> Option<&Value>| {
        params.get(list).and_then(Value::as_array).is_some_and(|l| l.iter().any(|v| at(v).and_then(Value::as_str).is_some_and(image)))
    };
    match id {
        "layer.marker" => params.get("image").and_then(Value::as_str).is_some_and(image),
        "layer.lineStrokes" => any("strokes", |st| st.get("markers")?.get("image")),
        "layer.fillLayers" => any("fills", |f| f.get("image")),
        "script.run" => params
            .get("script")
            .and_then(Value::as_str)
            .is_some_and(|s| script_uses(s, |id, params| command_sets_marker_image(id, params, image))),
        _ => false,
    }
}

/// Whether marker image `p` is an SVG ([`command_uses_svg_marker`]'s reason, for saved symbology).
fn svg_picture(p: rustgis_map::Picture) -> bool {
    rustgis_render::picture_marker_is_svg(p.base64())
}

/// Use the executor's line grammar; comments/invalid lines are not executable commands, and
/// script_line refuses nested scripts, so this check cannot recurse through script.run. The one
/// level it reads further is the steps a line creates ([`created_task_steps_use`]) and the cell it
/// writes ([`written_cell`]).
fn script_uses(script: &str, uses: impl Fn(&str, &Value) -> bool) -> bool {
    script_lines_use(script, |id, params| command_uses(&uses, id, params))
}

/// Whether `check` holds for any command of `script`'s lines, as many as a script takes.
fn script_lines_use(script: &str, check: impl Fn(&str, &Value) -> bool) -> bool {
    script
        .lines()
        .take(crate::cmd::workflows::MAX_SCRIPT_LINES)
        .any(|line| crate::script_line(line).is_some_and(|parsed| parsed.is_ok_and(|(id, params)| check(&id, &params))))
}

/// `uses` on a saved command and, for a command given a model's graph inline (`model.run`,
/// `model.new`, `model.save`), on each of the graph's tool nodes as on a saved model's steps
/// (#2758), and for `model.new` given its `steps` inline, on each step: that graph or those steps
/// are in no saved model, so nothing else reads them, and an older reader would replay them with
/// the option dropped. For the same reason, on the steps that `task.new` and `task.addStep` create
/// ([`created_task_steps_use`], #3657), and on the lines of the notebook cell that
/// `notebook.addCell` and `notebook.editCell` write ([`written_cell`], #4602).
fn command_uses(uses: &impl Fn(&str, &Value) -> bool, id: &str, params: &Value) -> bool {
    inline_command_uses(uses, id, params)
        || created_task_steps_use(id, params, uses)
        || written_cell(id, params).is_some_and(|cell| {
            script_lines_use(cell, |id, params| inline_command_uses(uses, id, params) || created_task_steps_use(id, params, uses))
        })
}

/// [`command_uses`] without the task steps that the command, or a cell it writes, creates.
fn own_command_uses(uses: &impl Fn(&str, &Value) -> bool, id: &str, params: &Value) -> bool {
    inline_command_uses(uses, id, params)
        || written_cell(id, params).is_some_and(|cell| script_lines_use(cell, |id, params| inline_command_uses(uses, id, params)))
}

/// `uses` on a command and on the graph or steps it is given inline, without the lines of a cell it
/// writes: a cell's own lines are read this way, so a cell written from a cell isn't followed
/// ([`writes_cells_two_levels_down`]).
fn inline_command_uses(uses: &impl Fn(&str, &Value) -> bool, id: &str, params: &Value) -> bool {
    uses(id, params)
        || (matches!(id, "model.run" | "model.new" | "model.save") && inline_graph_uses(params, uses))
        || (id == "model.new" && inline_steps_uses(params, uses))
}

/// The source of the notebook cell command `id` writes, if its lines may run as commands:
/// `notebook.addCell`'s unless its `kind` is another than code, and `notebook.editCell`'s, which
/// doesn't say the kind of the cell it changes. In a notebook in another language the lines aren't
/// commands; the step doesn't say that either, so one that reads as a command is counted.
fn written_cell<'a>(id: &str, params: &'a Value) -> Option<&'a str> {
    match id {
        "notebook.addCell" if crate::cmd::ps(params, "kind").unwrap_or("code") == "code" => crate::cmd::ps(params, "source"),
        "notebook.editCell" => crate::cmd::ps(params, "source"),
        _ => None,
    }
}

/// Whether command `id` writes a cell that holds a command line, whatever the line needs. The line
/// grammar takes any single word as a command, so a cell of text or of another language would
/// count: only words joined by dots, as commands are named (`map.theme.add`), do.
fn writes_a_command_line(id: &str, params: &Value) -> bool {
    let word = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    written_cell(id, params).is_some_and(|cell| script_lines_use(cell, |id, _| id.contains('.') && id.split('.').all(word)))
}

/// Whether the cell that command `id` writes has a line that writes command lines in a cell again.
/// No walk reads those ([`inline_command_uses`]): they can be nested as deep as a file cares to
/// write, as with created steps ([`creates_steps_two_levels_down`]).
fn writes_cells_two_levels_down(id: &str, params: &Value) -> bool {
    written_cell(id, params).is_some_and(|cell| script_lines_use(cell, writes_a_command_line))
}

/// Whether a saved task's step is read for what it requires. A task refuses every `task.` step when
/// it runs, so the steps that `task.new` and `task.addStep` would create never exist, and those two
/// are left out. Any other saved step that carries a document, `task.import` among them, requires
/// what the document needs whether or not it runs (#3476), so it is read.
fn read_as_task_step(command: &str) -> bool {
    !matches!(command, "task.new" | "task.addStep")
}

/// The task steps command `id` creates, as it takes them: `task.new`'s `steps`, an array of at most
/// `MAX_TASK_STEPS` (more is refused there), and `task.addStep`'s own `params`.
fn created_steps<'a>(id: &str, params: &'a Value) -> &'a [Value] {
    match id {
        "task.new" => params
            .get("steps")
            .and_then(Value::as_array)
            .filter(|steps| steps.len() <= crate::cmd::items::MAX_TASK_STEPS)
            .map_or(&[][..], Vec::as_slice),
        "task.addStep" => std::slice::from_ref(params),
        _ => &[],
    }
}

/// A created step's command and parameters.
fn created_step(step: &Value) -> (&str, &Value) {
    (step.get("command").and_then(Value::as_str).unwrap_or(""), step.get("params").unwrap_or(&Value::Null))
}

/// The script a created step runs, if it is a `script.run`.
fn created_script(step: &Value) -> Option<&str> {
    let (command, params) = created_step(step);
    (command == "script.run").then(|| params.get("script").and_then(Value::as_str)).flatten()
}

/// What the steps a command creates use ([`created_steps`]). They are read leniently: a step the
/// command would refuse for another reason, such as a missing `title`, may require more than
/// needed. A `model.run` with its graph and a `script.run` with its lines are read into. One that
/// creates task steps in turn isn't read as a step ([`read_as_task_step`]), as in a saved task.
///
/// One level only: the steps that a created step's script creates in turn aren't read here.
/// [`collect_opened_project`] requires every capability for them instead
/// ([`creates_steps_two_levels_down`]): such lines can be nested as deep as a file cares to write
/// (`\u` escapes keep it from doubling at each level), and every check would walk the whole nest.
fn created_task_steps_use(id: &str, params: &Value, uses: &impl Fn(&str, &Value) -> bool) -> bool {
    created_steps(id, params).iter().any(|step| match created_script(step) {
        // Its lines are read here, not by the check's own `script.run` arm, which would follow
        // what they create.
        Some(script) => script_lines_use(script, |id, params| own_command_uses(uses, id, params)),
        None => {
            let (command, params) = created_step(step);
            command != "script.run" && read_as_task_step(command) && own_command_uses(uses, command, params)
        }
    })
}

/// Whether a step that command `id` creates holds lines that no walk reads: those of a script or a
/// cell that create task steps again, or that write command lines in a cell from a cell. A line
/// creates steps when one of them names a command a task runs, as a created step is read
/// ([`created_task_steps_use`]). Any such step counts, even one that needs nothing, such as
/// `map.zoomIn`: telling them apart would mean reading the nest this avoids. One that can't be
/// taken as a step, such as a bare `task.addStep`, creates nothing.
fn creates_steps_two_levels_down(id: &str, params: &Value) -> bool {
    let creates_steps = |id: &str, params: &Value| {
        created_steps(id, params).iter().any(|step| {
            let (command, _) = created_step(step);
            !command.is_empty() && read_as_task_step(command)
        })
    };
    let unread_in_cell = |cell: &str| script_lines_use(cell, |id, params| creates_steps(id, params) || writes_a_command_line(id, params));
    created_steps(id, params).iter().any(|step| {
        let (command, params) = created_step(step);
        match created_script(step) {
            Some(script) => {
                script_lines_use(script, |id, params| creates_steps(id, params) || written_cell(id, params).is_some_and(unread_in_cell))
            }
            None => written_cell(command, params).is_some_and(unread_in_cell),
        }
    })
}

/// A `model.new`'s inline `steps` read as it reads them: an array of `{tool, params}`, at most
/// `MAX_NODES` (more is refused there, so needs nothing), each checked by the leaf check only, and
/// one naming `script.run` skipped, as for a graph's node ([`inline_graph_uses`]).
fn inline_steps_uses(params: &Value, uses: &impl Fn(&str, &Value) -> bool) -> bool {
    params.get("steps").and_then(Value::as_array).filter(|steps| steps.len() <= crate::model::MAX_NODES).is_some_and(|steps| {
        steps.iter().any(|step| {
            let tool = step.get("tool").and_then(Value::as_str).unwrap_or("");
            tool != "script.run" && uses(tool, step.get("params").unwrap_or(&Value::Null))
        })
    })
}

/// A graph read as the run reads it (`model::graph_from_json_counted`): an object with `nodes`, at
/// most `MAX_NODES` nodes and `MAX_EDGES` connections (a bigger one is refused there, so needs
/// nothing), and only a node of kind `tool` runs, with `params` that aren't an object dropped (the
/// checks read nothing from one). Read in place, without a copy, so a node the run drops (an empty
/// or repeated id, an unreadable `x`, a `layer` that isn't text) is read here all the same: that
/// only over-requires, which is safe, and a node it can't use never hides the others.
///
/// No recursion: a node is checked by the leaf check only. A node runs a tool (`model::tool_of`),
/// so one naming a command, `model.run` included, fails there and is read as the id no check
/// matches; and one naming `script.run` is skipped, as its check is the one that reads into a
/// script, which could hold another graph.
fn inline_graph_uses(params: &Value, uses: &impl Fn(&str, &Value) -> bool) -> bool {
    let Some(graph) = params.get("graph") else { return false };
    let few = |key: &str, max: usize| graph.get(key).and_then(Value::as_array).is_none_or(|list| list.len() <= max);
    few("edges", crate::model::MAX_EDGES)
        && graph.get("nodes").and_then(Value::as_array).filter(|nodes| nodes.len() <= crate::model::MAX_NODES).is_some_and(|nodes| {
            nodes.iter().any(|node| {
                let tool = node.get("tool").and_then(Value::as_str).unwrap_or("");
                node.get("kind").and_then(Value::as_str) == Some("tool")
                    && tool != "script.run"
                    && uses(tool, node.get("params").unwrap_or(&Value::Null))
            })
        })
}

fn relief_effects(layer: &Layer) -> bool {
    layer.raster.as_ref().is_some_and(|r| {
        matches!(&r.style.renderer, RasterRenderer::ShadedRelief { shadow, sky, fill, rock, .. }
            if *shadow != 0.0 || *sky != 0.0 || *fill != 0.0 || rock.is_some())
    })
}

/// Whether a layer sets Shaded Relief's ambient or balanced light (#1977): newer than
/// `shaded-relief-effects`, so a reader that knows only that would drop them.
fn relief_light(layer: &Layer) -> bool {
    layer.raster.as_ref().is_some_and(
        |r| matches!(&r.style.renderer, RasterRenderer::ShadedRelief { ambient, balanced, .. } if ambient.is_some() || *balanced),
    )
}

/// Whether a layer sets how soft its Shaded Relief's cast shadows are (#3144): an older reader
/// would trace them at the default and save the layer again without the setting.
fn sets_shadow_softness(layer: &Layer) -> bool {
    layer
        .raster
        .as_ref()
        .is_some_and(|r| matches!(&r.style.renderer, RasterRenderer::ShadedRelief { shadow_softness, .. } if shadow_softness.is_some()))
}

/// Whether a layer sets its Shaded Relief's aerial perspective (#3141): an older reader would draw
/// the low ground without its haze and save the layer again without the setting.
fn sets_aerial(layer: &Layer) -> bool {
    layer.raster.as_ref().is_some_and(|r| matches!(&r.style.renderer, RasterRenderer::ShadedRelief { aerial, .. } if *aerial != 0.0))
}

/// Whether a layer sets its Shaded Relief's texture (#3146): an older reader would draw it without
/// and save it away.
fn sets_texture(layer: &Layer) -> bool {
    layer.raster.as_ref().is_some_and(|r| matches!(&r.style.renderer, RasterRenderer::ShadedRelief { texture, .. } if *texture != 0.0))
}

/// Whether a raster layer is coloured at fixed values (#4002): an older reader would draw its ramp
/// over the stretch instead, and save the values away.
fn sets_color_stops(layer: &Layer) -> bool {
    layer.raster.as_ref().is_some_and(|r| r.style.renderer.stops().is_some())
}

/// Whether a layer gives its Shaded Relief rock hachures (#5195): an older reader would draw it
/// without and save it away.
fn sets_rock_hachures(layer: &Layer) -> bool {
    layer.raster.as_ref().is_some_and(|r| matches!(&r.style.renderer, RasterRenderer::ShadedRelief { rock_hachures: Some(_), .. }))
}

/// Whether a layer sets its Shaded Relief's terrain type (#3142): an older reader would light it
/// from its unshaped slopes and save the layer again without the setting.
fn sets_terrain_type(layer: &Layer) -> bool {
    layer
        .raster
        .as_ref()
        .is_some_and(|r| matches!(&r.style.renderer, RasterRenderer::ShadedRelief { terrain_type, .. } if *terrain_type != 0.0))
}

/// Whether a layer sets its Shaded Relief's detail on flat ground (#3143): an older reader would
/// draw flat ground even and save the layer again without the setting (even at an amount of 0,
/// which draws none but is saved, with its size).
fn sets_flats(layer: &Layer) -> bool {
    layer.raster.as_ref().is_some_and(|r| matches!(&r.style.renderer, RasterRenderer::ShadedRelief { flats: Some(_), .. }))
}

/// Whether a layer colours its Shaded Relief's light (#3772): an older reader would draw it white
/// and save the layer again without the colours.
fn colours_light(layer: &Layer) -> bool {
    layer.raster.as_ref().is_some_and(|r| {
        matches!(&r.style.renderer, RasterRenderer::ShadedRelief { sun_color, shadow_color, .. } if sun_color.is_some() || shadow_color.is_some())
    })
}

/// Whether a layer gives its Shaded Relief tones (#3997): an older reader would draw it with its
/// ramp or in white light and save the layer again without them.
fn sets_tones(layer: &Layer) -> bool {
    layer.raster.as_ref().is_some_and(|r| matches!(&r.style.renderer, RasterRenderer::ShadedRelief { tones: Some(_), .. }))
}

/// Whether a raster layer has a tone curve (#3148): an older reader would draw it without and save
/// the layer again without the curve.
fn sets_tone_curve(layer: &Layer) -> bool {
    layer.raster.as_ref().is_some_and(|r| !r.style.curve.is_identity())
}

/// Whether a layer adapts its Shaded Relief's light to the landforms (#3149): an older reader would
/// light it from one azimuth and save the layer again without the setting.
fn sets_adapt(layer: &Layer) -> bool {
    layer.raster.as_ref().is_some_and(|r| matches!(&r.style.renderer, RasterRenderer::ShadedRelief { adapt, .. } if *adapt != 0.0))
}

/// Whether a layer adjusts its Shaded Relief's Z factor to the scale (#4000): an older reader would
/// light it with the one Z factor and save the layer again without the setting.
fn sets_z_adjust(layer: &Layer) -> bool {
    layer.raster.as_ref().is_some_and(|r| matches!(&r.style.renderer, RasterRenderer::ShadedRelief { z_adjust: Some(_), .. }))
}

/// Whether a layer generalises its Shaded Relief (#3145): an older reader would light every
/// landform and save the layer again without the setting.
fn sets_generalize(layer: &Layer) -> bool {
    layer
        .raster
        .as_ref()
        .is_some_and(|r| matches!(&r.style.renderer, RasterRenderer::ShadedRelief { generalize, .. } if *generalize != 0.0))
}

/// Whether a raster layer holds hand-edited class labels or colour overrides (#889): an older
/// reader would drop them on load and save the layer again without them.
fn sets_raster_class_style(layer: &Layer) -> bool {
    layer.raster.as_ref().is_some_and(|r| r.style.renderer.has_class_overrides())
}

/// Whether a layer is a window of a Zarr variable following the time slider (#1720): an older
/// reader would drop the window and read the whole map at each step.
fn zarr_window(layer: &Layer) -> bool {
    layer.raster.as_ref().and_then(|r| r.time_zarr.as_ref()).is_some_and(|z| z.window.is_some())
}

/// Whether a raster's values are in physical units, a band's scale applied (#3882): an older
/// reader would read them as stored, under a style in physical units, and save it so. A raster
/// read to scale whose file gives no scale reads the same either way, and needs nothing; one not
/// read yet is counted, as its file may give one.
fn raster_scaled(layer: &Layer) -> bool {
    layer
        .raster
        .as_ref()
        .is_some_and(|r| r.scaled && r.preview_ok("checking the displayed bands' units").is_none_or(|d| d.in_physical_units))
}

/// Whether a raster keeps the Earth Engine image and box its cells were read from (#5550).
fn earth_engine_source(layer: &Layer) -> bool {
    layer.raster.as_ref().is_some_and(|r| r.earth_engine.is_some())
}

/// Whether a scan keeps the control points it was fitted to (`raster.georeference` with
/// `keepSource`): an older reader would read its file as laid over the view and save it so,
/// dropping the fit.
fn scan_fit(layer: &Layer) -> bool {
    layer.raster.as_ref().is_some_and(|r| r.georef.is_some())
}

/// An older reader would draw the scan unturned, in its box, and save it so (#5932).
fn scan_turn(layer: &Layer) -> bool {
    // A turn of nothing (0, a whole number of turns) is no turn, as `command_turns_scan` reads it.
    layer.raster.as_ref().is_some_and(|r| r.turn.is_some_and(|t| rustgis_map::raster::turn_degrees(t) != 0.0))
}

/// An older reader would draw the stored JPEG pixels in a box chosen for the turned ones.
fn scan_exif(layer: &Layer) -> bool {
    layer.raster.as_ref().is_some_and(|r| r.scan_exif.is_some())
}

/// Whether a cloud-optimised GeoTIFF's tile layer draws its values in physical units (#3955), at
/// any of its dates: an older reader would take its address's look for part of the address, and
/// draw the file with its own look.
fn tile_scaled(t: &rustgis_map::TileLayer) -> bool {
    let mut addresses = std::iter::once(&t.url).chain(&t.time_url).chain(t.time_urls.iter().map(|(_, u)| u));
    t.kind == rustgis_map::tiles::TileKind::Cog && addresses.any(|u| address_scaled(u))
}

/// Whether some of a dated tile layer's files are public (#5922): an older reader would send the
/// other dates' login with them, and save the layer without saying which they are.
fn tile_public_dates(t: &rustgis_map::TileLayer) -> bool {
    !t.time_public.is_empty()
}

/// A COG address whose look draws in physical units: embeddings, dequantised from their stored
/// values, never are.
fn address_scaled(url: &str) -> bool {
    let look = crate::render::rustgis_tiles::cog::split(url).1;
    look.scaled && !look.aef
}

/// Whether a raster keeps where its rows were read from (#3055): an older reader would save it
/// again without the address, range and box.
fn grib_rows(layer: &Layer) -> bool {
    layer.raster.as_ref().is_some_and(|r| r.rows.is_some())
}

/// Whether a dataset is saved in a coordinate system of its own (`Dataset::held_in`): an older
/// reader would take its coordinates for longitude/latitude, and save it again without its
/// system (one with no features too, such as a template's layers).
fn held_natively(ds: &rustgis_data::Dataset) -> bool {
    !ds.windowed && ds.coord_crs() != rustgis_data::raster::Crs::LonLat
}

/// Whether a dataset is saved with a coordinate system block (`Dataset::crs_block`), a window
/// onto a source too, which an older reader would save again without.
fn has_crs_block(ds: &rustgis_data::Dataset) -> bool {
    ds.crs_block.is_some()
}

/// Whether a layer is saved with heights or measures of its features' vertices (#726), in its
/// features or in the features its archive of edits keeps: an older reader would open them in x
/// and y alone and save the project again without them.
fn saves_heights(layer: &Layer) -> bool {
    layer.dataset.saves_zm()
        || layer
            .design
            .archive
            .iter()
            .flatten()
            .any(|entry| [&entry.before, &entry.after].into_iter().flatten().any(|feature| feature.zm().is_some()))
}

/// Whether a layer's labels follow a guide line layer (#2262): an older reader would drop the
/// guide, and place and save them as without it.
fn label_guide(layer: &Layer) -> bool {
    layer.labels.in_order().any(|c| c.guide.is_some())
}

/// Whether a layer's features are obstacles for labels (#3526, #3613, #3675): an older reader would drop the
/// weight, and place and save the labels as without it.
fn label_obstacle(layer: &Layer) -> bool {
    layer.labels.obstacle_weight > 0
}

/// Whether a layer's label classes weigh other than the default (#2803): an older reader would
/// drop the weights, and place and save the labels as without them.
fn label_weight(layer: &Layer) -> bool {
    layer.labels.in_order().any(|c| c.weight != rustgis_map::symbology::DEFAULT_LABEL_WEIGHT)
}

/// Whether a layer's label classes keep other than the default room free (#2828): an older reader
/// would drop the clearances, and place and save the labels as without them.
fn label_clearance(layer: &Layer) -> bool {
    layer.labels.in_order().any(|c| c.clearance != rustgis_map::symbology::DEFAULT_LABEL_CLEARANCE)
}

/// Whether a layer's label classes remove duplicates (#2847): an older reader would drop the
/// setting, and place and save every label.
fn removes_duplicate_labels(layer: &Layer) -> bool {
    layer.labels.in_order().any(|c| c.remove_duplicates.is_some())
}

/// Whether a layer's label classes stack (#3779): an older reader would drop the setting, and place
/// and save the labels on one line.
fn stacks_labels(layer: &Layer) -> bool {
    layer.labels.in_order().any(|c| c.stack)
}

/// Whether a layer's label classes move their crowded labels apart (#4528): an older reader would
/// drop the setting, and place them one at a time. One with repel but not its `breaks` would drop
/// that, whatever it is, and a later one would read the default in the file it saves.
fn repels_labels(layer: &Layer) -> bool {
    layer.labels.in_order().any(|c| c.repel.is_some())
}

/// Whether a label class underlines the names with a line back to their feature, or starts its
/// annotations' lines at a dot (#4825): an older reader would draw and save them without.
fn draws_callouts_anew(class: &rustgis_map::LabelClass) -> bool {
    !class.line_style.is_simple() || class.callout_dot
}

/// A saved `labels.move` along a line: an older reader needs its `to`, or moves the label onto it.
/// (Not a `labels.class.update` with `slide`, which moves nothing: see [`slides_labels`].)
fn command_moves_labels_along(id: &str, params: &Value) -> bool {
    match id {
        "labels.move" => ["along", "side"].iter().any(|k| params.get(k).is_some_and(|v| !v.is_null())),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_moves_labels_along)),
        _ => false,
    }
}

/// Whether a label class keeps labels moved along their lines. Its `slide` alone needs nothing: it
/// says how a drag goes, so an older reader, whose drags don't slide, shows the same map without it.
fn slides_labels(class: &rustgis_map::LabelClass) -> bool {
    class.moved.iter().any(|m| m.line.is_some())
}

/// Whether a label class ranks its own labels (#4826): an older reader would drop the setting, and
/// place and save them in the rows' order.
fn ranks_labels(class: &rustgis_map::LabelClass) -> bool {
    class.priority.is_some()
}

/// Whether a layer's label classes have an overrun (#4442).
fn overruns_labels(layer: &Layer) -> bool {
    layer.labels.in_order().any(|c| c.overrun.is_some())
}

/// Whether a layer's label classes start their callout lines at fields (#4558): an older reader would
/// start them at the annotation's own point, and save the layer again without the setting.
fn callouts_from_fields(layer: &Layer) -> bool {
    layer.labels.in_order().any(|c| c.callout_from.is_some())
}

/// Whether a layer's label classes have a minimum size (#3898): an older reader would drop it, and
/// place and save the labels at their size only.
fn shrinks_labels(layer: &Layer) -> bool {
    layer.labels.in_order().any(|c| c.min_size.is_some())
}

/// A Unique Values class order kept as listed (#3319).
const UNIQUE_KEEP_ORDER: &str = "unique-keep-order";

/// Whether Unique Values classes keep the order they are listed in (#3319): an older reader would
/// list them sorted, and save them so.
fn keeps_class_order(renderer: &rustgis_map::Renderer) -> bool {
    matches!(renderer, rustgis_map::Renderer::Unique { keep_order: true, .. })
}

/// Whether Unique Values keep a heading set by hand (#2549): an older reader would show the field's
/// name or the expression, and save them so.
fn has_heading(renderer: &rustgis_map::Renderer) -> bool {
    matches!(renderer, rustgis_map::Renderer::Unique { heading: Some(_), .. })
}

/// A saved step can set or clear a divisor before any layer has one.
fn command_normalizes_classes(id: &str, params: &Value) -> bool {
    match id {
        "layer.symbology" => {
            params.get("normalization").is_some()
                && params["type"]
                    .as_str()
                    .is_some_and(|kind| kind.eq_ignore_ascii_case("graduated") || kind.eq_ignore_ascii_case("graduatedcolors"))
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_normalizes_classes)),
        _ => false,
    }
}

/// A saved `layer.symbology` that sets or removes Unique Values' heading (#2549), in a model or
/// script too: an older reader ignores the key and makes the classes anew, where a heading given
/// alone leaves them as they are.
fn command_heads_classes(id: &str, params: &Value) -> bool {
    match id {
        "layer.symbology" => params.get("heading").is_some() && crate::cmd::layer::symbology_is_unique(params),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_heads_classes)),
        _ => false,
    }
}

/// Whether two of a map's rasters share one embedded file (the layers of an uploaded PDF, #3442),
/// which is written once: an older reader would leave the others without it, and save them so.
fn shares_embedded_files(map: &Map) -> bool {
    let mut seen = std::collections::HashSet::new();
    map.layers.iter().filter_map(|l| l.raster.as_ref()?.embedded.as_ref()).any(|f| !seen.insert(std::sync::Arc::as_ptr(f)))
}

fn has_field_time_zone(dataset: &rustgis_data::Dataset) -> bool {
    dataset.fields.iter().any(|f| f.zone.is_some())
}

fn has_dbf_encoding(layer: &Layer) -> bool {
    layer.dataset.dbf_encoding.is_some() || layer.source.as_ref().is_some_and(|s| s.dbf_encoding.is_some())
}

/// A `layer.invertPolygons` that fills outside a layer's polygons (#882 piece 8d), in a model or
/// script too.
fn command_inverts_polygons(id: &str, params: &Value) -> bool {
    match id {
        "layer.invertPolygons" => params.get("on").and_then(Value::as_bool) != Some(false),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_inverts_polygons)),
        _ => false,
    }
}

/// A `layer.mergeFeatures` that merges a layer's features (#882 piece 8d), in a model or script too.
fn command_merges_features(id: &str, params: &Value) -> bool {
    match id {
        "layer.mergeFeatures" => params.get("on").and_then(Value::as_bool) != Some(false),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_merges_features)),
        _ => false,
    }
}

/// A saved `layer.aggregation` that draws clusters (#882 piece 8c): an older reader refuses the
/// shape, so the command would fail there.
fn command_draws_clusters(id: &str, params: &Value) -> bool {
    match id {
        "layer.aggregation" => params.get("shape").and_then(Value::as_str) == Some("cluster"),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_draws_clusters)),
        _ => false,
    }
}

/// A saved `layer.aggregation` that draws points displaced (#882 piece 8c): an older reader refuses
/// the shape, so the command would fail there.
fn command_displaces(id: &str, params: &Value) -> bool {
    match id {
        "layer.aggregation" => params.get("shape").and_then(Value::as_str) == Some("displacement"),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_displaces)),
        _ => false,
    }
}

/// A saved `layer.aggregation` that sets a displacement's centre outline (#882 piece 8c): an older
/// reader ignores the key, drawing it dark grey.
fn command_outlines_centre(id: &str, params: &Value) -> bool {
    match id {
        // Null too, which takes the outline away; and true, which puts it back where it was taken
        // away, while an older reader, not knowing the key, would leave it away.
        "layer.aggregation" => params.get("centerOutline").is_some(),
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_outlines_centre)),
        _ => false,
    }
}

/// Whether a line layer's widths come from a field (#3684), which an older reader would keep
/// unused. A mapping kept unused here too (a layer of graphics) draws alike in both.
fn sizes_lines(layer: &Layer) -> bool {
    layer.size_by.is_some() && rustgis_map::symbol_by::SizeBy::applies_to(layer) && rustgis_map::symbol_by::SizeBy::sets_widths(layer)
}

/// A GrADS descriptor's layer whose cells equal to `UNDEF` are kept as values (#3888): an older
/// reader would read them as no data and save the layer again without the choice.
fn grads_undef_kept(layer: &Layer) -> bool {
    layer.raster.as_ref().is_some_and(|r| r.undef_kept)
}

/// A GrADS descriptor's layer read at a variable, level or time chosen (#3888): an older reader
/// would read the first and save the layer again without the choice.
fn grads_grid_picked(layer: &Layer) -> bool {
    layer.raster.as_ref().is_some_and(|r| r.embedded.is_none() && r.is_grads_pick())
}

/// A saved step that adds a GrADS grid of a variable, level or time chosen, or repairs a layer to one:
/// an older reader reads the first.
fn command_picks_grads_grid(id: &str, params: &Value) -> bool {
    let text = |k: &str| params.get(k).and_then(Value::as_str).map(str::trim);
    // Another file's are ignored by any reader, and blank ones choose nothing.
    let grads = || {
        params.get("ctl").is_some_and(|v| !v.is_null())
            || text("path").is_some_and(rustgis_data::raster::grads::is_descriptor_name)
            || text("url").is_some_and(crate::cmd::layer::is_grads_address)
    };
    match id {
        "layer.addData" | "layer.addUrl" | "layer.addDownload" => {
            grads() && crate::cmd::raster::grads_read(params).is_ok_and(|read| read.pick.text().is_some())
        }
        // Its "table" names the grid (`RasterLayer::relinked`); left out, the layer keeps its own.
        "layer.repairSource" => {
            use rustgis_data::raster::grads::Pick;
            grads() && text("table").is_some_and(|t| Pick::of_text(t).is_ok_and(|pick| pick.text().is_some()))
        }
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_picks_grads_grid)),
        _ => false,
    }
}

/// A GeoTIFF layer given its system (#4500), which an older reader would ignore.
fn geotiff_crs(layer: &Layer) -> bool {
    layer.raster.as_ref().is_some_and(|r| {
        r.crs.as_deref().is_some_and(|c| !c.trim().is_empty())
            && r.file_name.as_deref().or(r.path.as_deref()).is_some_and(rustgis_data::raster::is_tiff_name)
    })
}

fn ascii_grid_crs(layer: &Layer) -> bool {
    layer.raster.as_ref().is_some_and(|r| {
        r.crs.as_deref().is_some_and(|c| !c.trim().is_empty())
            && r.file_name.as_deref().or(r.path.as_deref()).is_some_and(rustgis_data::raster::is_ascii_name)
    })
}

/// Whether a layer is set to be drawn as a heat map (#882 piece 8b), kept even where it doesn't
/// apply (a layer that isn't of points), since an older reader would save it as bins.
fn heat_map(layer: &Layer) -> bool {
    layer.aggregation.as_ref().is_some_and(|a| a.heat.is_some())
}

/// Whether a layer is set to be drawn as clusters (#882 piece 8c), kept even where it doesn't
/// apply (a layer that isn't of points), since an older reader would save it as bins.
fn clusters(layer: &Layer) -> bool {
    layer.aggregation.as_ref().is_some_and(|a| a.cluster.is_some())
}

/// Whether a layer is set to be drawn displaced (#882 piece 8c), kept even where it doesn't apply,
/// as [`clusters`] is.
fn displaced(layer: &Layer) -> bool {
    layer.aggregation.as_ref().is_some_and(|a| a.displacement.is_some())
}

/// Whether a layer's displacement outlines its centre otherwise than dark grey, or not at all
/// (#882 piece 8c), kept as `displaced` keeps it.
fn outlines_centre(layer: &Layer) -> bool {
    layer
        .aggregation
        .as_ref()
        .and_then(|a| a.displacement.as_ref())
        .is_some_and(|d| d.centre_outline != rustgis_map::effects::Displacement::default().centre_outline)
}

fn has_lidar_crs_override(layer: &Layer) -> bool {
    layer.source.as_ref().is_some_and(|source| source.lidar_crs.is_some())
}

fn has_parquet_columns(layer: &Layer) -> bool {
    layer.source.as_ref().is_some_and(|source| !source.columns.is_empty())
}

fn has_parquet_crs_override(layer: &Layer) -> bool {
    layer.source.as_ref().is_some_and(|source| source.parquet_crs.is_some())
}

/// A GeoParquet read in place at a geometry column it names, by its path or its uploaded file.
fn has_parquet_geometry_column(layer: &Layer) -> bool {
    layer.source.as_ref().is_some_and(|source| {
        source.table.is_some() && source.path.as_deref().or(source.file_name.as_deref()).is_some_and(crate::cmd::layer::is_parquet_name)
    })
}

/// Whether a layer lists rows whose GeoPackage holds curves, or parts that weren't loaded. Without the
/// list, an older reader lets a merge or a cut delete them on the next save.
fn gpkg_not_whole(layer: &Layer) -> bool {
    layer.gpkg.as_ref().and_then(|edit| edit.not_whole.as_ref()).is_some_and(|keys| !keys.is_empty())
}

/// The capabilities a layer needs, in [`map_capabilities`]'s order.
fn layer_capabilities(layer: &Layer) -> Vec<&'static str> {
    [
        (relief_effects(layer), "shaded-relief-effects"),
        (relief_light(layer), "shaded-relief-light"),
        (sets_shadow_softness(layer), "shaded-relief-shadow-softness"),
        (sets_aerial(layer), "shaded-relief-aerial"),
        (sets_terrain_type(layer), "shaded-relief-terrain-type"),
        (sets_flats(layer), "shaded-relief-flats"),
        (sets_generalize(layer), "shaded-relief-generalize"),
        (sets_raster_class_style(layer), "raster-class-style"),
        (colours_light(layer), "shaded-relief-light-color"),
        (sets_tone_curve(layer), "raster-tone-curve"),
        (sets_adapt(layer), "shaded-relief-adapt"),
        (sets_z_adjust(layer), "shaded-relief-z-scaling"),
        (sets_tones(layer), "shaded-relief-tones"),
        (sets_texture(layer), "shaded-relief-texture"),
        (sets_rock_hachures(layer), "shaded-relief-rock-hachures"),
        (sets_color_stops(layer), super::RASTER_COLOR_STOPS),
        (layer.size_by.is_some(), super::SIZE_BY_CAPABILITY),
        (sizes_lines(layer), super::LINE_WIDTH_BY_CAPABILITY),
        (heat_map(layer), super::HEAT_MAP),
        (clusters(layer), super::POINT_CLUSTERS),
        (layer.merged, super::FEATURES_MERGED),
        (layer.inverted, super::POLYGONS_INVERTED),
        (displaced(layer), super::POINT_DISPLACEMENT),
        (outlines_centre(layer), super::DISPLACEMENT_CENTRE_OUTLINE),
        (layer.has_picture_markers(), "picture-markers"),
        (layer.any_picture(svg_picture), "svg-markers"),
        (zarr_window(layer), "zarr-window"),
        (grib_rows(layer), "grib-rows-source"),
        // Masked by a raster's values (#3147): an older reader would draw it whole and save it so.
        (layer.raster_mask.is_some(), "layer-raster-mask"),
        // A drop shadow (#3734): an older reader would draw the layer without it and save it so.
        (layer.shadow.is_some(), "layer-shadow"),
        // An outer glow (#3734): an older reader would draw the layer without it and save it so.
        (layer.glow.is_some(), "layer-glow"),
        // Joins (#4161): an older reader would drop them and save the project without.
        (!layer.joins.is_empty(), "layer-joins"),
        // Rows whose GeoPackage holds more than the layer does (#6170): an older reader would merge or
        // cut their segments and save over the only copy of their curves.
        (gpkg_not_whole(layer), super::GPKG_NOT_WHOLE),
        // Its own tone (#5200): an older reader would draw it in its own colours and save it so.
        (layer.tone.is_some(), "layer-tone"),
        // Only inside or outside a polygon layer's shapes: an older reader would tone it whole.
        (layer.tone.as_ref().is_some_and(|t| t.mask.is_some()), "layer-tone-mask"),
        // Blended additively (#2521): an older reader doesn't know the mode.
        (layer.blend == Blend::Add || layer.feature_blend == Blend::Add, super::BLEND_ADD),
        // Its features blended with each other: an older reader would draw and save it without.
        (layer.feature_blend != Blend::Normal, super::FEATURE_BLEND),
        // Blended with one of the modes added after it (#3998): an older reader doesn't know them.
        (layer.blend.is_tones() || layer.feature_blend.is_tones(), super::BLEND_TONES),
        // A credit of its own: an older reader would show the file's, or none, and save it so.
        (layer.credit.is_some(), "layer-credit"),
        // Which credits it joins (#5081): an older reader would save it without, for good.
        (!layer.credit_sources.is_empty(), "layer-credit-sources"),
        // Exclusions from Needs attention: an older reader would drop them on saving.
        (!layer.exclusions.is_empty(), super::ATTENTION_EXCLUSIONS),
        (raster_scaled(layer), "raster-scaled"),
        // The Earth Engine box its cells came from: an older reader would save it without.
        (earth_engine_source(layer), "earth-engine-source"),
        (scan_exif(layer), "scan-exif"),
        (scan_fit(layer), "scan-fit"),
        (scan_turn(layer), "scan-turn"),
        (keeps_class_order(&layer.renderer), UNIQUE_KEEP_ORDER),
        (has_heading(&layer.renderer), super::UNIQUE_HEADING),
        (layer.renderer.normalization().is_some(), super::GRADUATED_NORMALIZATION),
        (layer.renderer.has_off(), super::CLASSES_OFF),
        (layer.keeps_fill_levels(), super::FILL_LEVELS),
        // An arrow along a line (#882 piece 9b): an older reader would draw a plain line.
        (layer.draws_arrows(), super::LINE_ARROWS),
        // A gradient along a line (#2524): an older reader would draw one colour.
        (layer.has_stroke_gradients(), super::LINE_GRADIENTS),
        // A gradient's colours by expression (#2524): an older reader would draw the stroke's own.
        (layer.symbol_by.sets_gradient(), super::LINE_GRADIENT_EXPRESSIONS),
        // The values its legend of sizes draws (#3388): an older reader would list its own.
        (chooses_legend_values(layer), super::SIZE_LEGEND_VALUES),
        (label_guide(layer), "label-guide"),
        (label_weight(layer), "label-weight"),
        (label_obstacle(layer), "label-obstacles"),
        (label_clearance(layer), "label-clearance"),
        (removes_duplicate_labels(layer), "label-duplicates"),
        (stacks_labels(layer), "label-stack"),
        (shrinks_labels(layer), "label-shrink"),
        (overruns_labels(layer), "label-overrun"),
        (layer.labels.in_order().any(slides_labels), "label-along-line"),
        (repels_labels(layer), "label-repel"),
        (repels_labels(layer), "label-repel-breaks"),
        (callouts_from_fields(layer), "label-callout-from"),
        (layer.labels.in_order().any(ranks_labels), "label-priority"),
        (layer.labels.in_order().any(draws_callouts_anew), "label-callout-line"),
        (held_natively(&layer.dataset), super::NATIVE_COORDINATES),
        (has_crs_block(&layer.dataset), super::CRS_BLOCK),
        (layer.dataset.polygon_on_left, super::POLYGON_ON_LEFT),
        (saves_heights(layer), super::FEATURE_HEIGHTS),
        (has_dbf_encoding(layer), super::DBF_ENCODING),
        (has_field_time_zone(&layer.dataset), super::FIELD_TIME_ZONE),
        (has_lidar_crs_override(layer), super::LIDAR_CRS_OVERRIDE),
        (has_parquet_columns(layer), super::PARQUET_COLUMNS),
        (has_parquet_crs_override(layer), super::PARQUET_CRS_OVERRIDE),
        (has_parquet_geometry_column(layer), super::PARQUET_GEOMETRY_COLUMN),
        (ascii_grid_crs(layer), "ascii-grid-crs"),
        (geotiff_crs(layer), "geotiff-crs"),
        (grads_undef_kept(layer), "grads-undef-kept"),
        (grads_grid_picked(layer), "grads-grid"),
    ]
    .into_iter()
    .filter_map(|(used, name)| used.then_some(name))
    .collect()
}

fn map_capabilities<'a>(maps: impl IntoIterator<Item = &'a Map>) -> Vec<&'static str> {
    let (
        mut block,
        mut shape,
        mut water,
        mut shore,
        mut block_water,
        mut walls_layer,
        mut relief,
        mut light,
        mut legends,
        mut sized,
        mut pictures,
        mut zarr,
        mut rows,
        mut mgrs,
        mut on_top,
        mut grid_color,
    ) = (false, false, false, false, false, false, false, false, false, false, false, false, false, false, false, false);
    let (mut polygon, mut svg, mut raster_mask, mut class_order, mut shared, mut credit) = (false, false, false, false, false, false);
    let mut credit_sources = false;
    let mut scaled = false;
    let mut public_dates = false;
    let mut oriented = false;
    let mut fitted = false;
    let mut turned = false;
    let mut exclusions = false;
    let mut snap_modes = false;
    let mut headed = false;
    let mut normalized = false;
    let mut classes_off = false;
    let mut fill_levels = false;
    let mut arrows = false;
    let (mut gradients, mut gradient_expressions, mut legend_values) = (false, false, false);
    let mut centre_outline = false;
    let (mut shadow, mut glow, mut tone, mut tone_mask) = (false, false, false, false);
    let mut joins = false;
    let mut not_whole = false;
    let (mut offline_area_id, mut paper, mut native, mut guided, mut weighed, mut cleared, mut deduped, mut stacked) =
        (false, false, false, false, false, false, false, false);
    let mut obstructing = false;
    let mut shrunk = false;
    let mut overrunning = false;
    let mut along = false;
    let mut repelling = false;
    let mut callouts_from = false;
    let mut ranked = false;
    let mut callout_lines = false;
    let mut dbf_encoding = false;
    let mut field_time_zone = false;
    let mut crs_block = false;
    let mut polygon_on_left = false;
    let mut heights = false;
    let mut lidar_crs = false;
    let mut parquet_columns = false;
    let mut parquet_crs = false;
    let mut parquet_geometry = false;
    let (mut crisp, mut bed, mut walls_top, mut soft, mut aerial, mut terrain_type, mut flats, mut generalize) =
        (false, false, false, false, false, false, false, false);
    let mut style_file = false;
    let mut tile_mask = false;
    let (mut additive, mut feature_blend, mut blend_tones) = (false, false, false);
    let mut earth_engine = false;
    let mut ascii_crs = false;
    let mut tiff_crs = false;
    let mut light_color = false;
    let mut widths = false;
    let mut tone_curve = false;
    let mut adapt = false;
    let mut z_scaling = false;
    let mut tones = false;
    let mut heat = false;
    let mut clustered = false;
    let mut merged = false;
    let mut inverted = false;
    let mut displacing = false;
    let mut texture = false;
    let mut hachured = false;
    let mut color_stops = false;
    let mut raster_class_style = false;
    let mut keyframe_turn = false;
    let mut undef_kept = false;
    let mut grid_picked = false;
    let mut empty_group_order = false;
    let mut themes = false;
    for map in maps {
        // Map themes (#4887), which an older reader would save the map without.
        themes |= !map.themes.is_empty();
        // A keyframe keeping a bearing or pitch (#4497), 0 included: an older reader would play
        // and export it at the camera's own and save it without, so it would follow the camera.
        keyframe_turn |= map.animation.iter().any(rustgis_map::view::Keyframe::keeps_turn);
        // An empty group anchored above a sibling in the outline (#4065): an older reader would
        // list it at the end of its level and save the map without `before`.
        empty_group_order |= map.groups.iter().any(|g| g.before.is_some());
        style_file |= map.tiles.iter().any(|t| t.kind == rustgis_map::tiles::TileKind::Style && t.local_file().is_some());
        offline_area_id |= map.offline_area_id.is_some();
        // A blank basemap's paper colour (#2532), which an older reader would draw and save white.
        paper |= map.paper.is_some();
        guided |= map.layers.iter().any(label_guide);
        weighed |= map.layers.iter().any(label_weight);
        obstructing |= map.layers.iter().any(label_obstacle);
        cleared |= map.layers.iter().any(label_clearance);
        deduped |= map.layers.iter().any(removes_duplicate_labels);
        stacked |= map.layers.iter().any(stacks_labels);
        shrunk |= map.layers.iter().any(shrinks_labels);
        overrunning |= map.layers.iter().any(overruns_labels);
        along |= map.layers.iter().any(|l| l.labels.in_order().any(slides_labels));
        repelling |= map.layers.iter().any(repels_labels);
        callouts_from |= map.layers.iter().any(callouts_from_fields);
        ranked |= map.layers.iter().any(|l| l.labels.in_order().any(ranks_labels));
        callout_lines |= map.layers.iter().any(|l| l.labels.in_order().any(draws_callouts_anew));
        dbf_encoding |= map.layers.iter().any(has_dbf_encoding);
        field_time_zone |= map.layers.iter().any(|l| has_field_time_zone(&l.dataset));
        lidar_crs |= map.layers.iter().any(has_lidar_crs_override);
        parquet_columns |= map.layers.iter().any(has_parquet_columns);
        parquet_crs |= map.layers.iter().any(has_parquet_crs_override);
        parquet_geometry |= map.layers.iter().any(has_parquet_geometry_column);
        // A tile layer drawn nearest (#2804), which an older reader would draw and save blended.
        crisp |= map.tiles.iter().any(|t| t.resampling != rustgis_map::raster::Resampling::Bilinear);
        // A tile layer masked by a polygon layer (#2530), which an older reader would draw whole.
        tile_mask |= map.tiles.iter().any(|t| t.mask.is_some());
        let blends = map.layers.iter().flat_map(|l| [l.blend, l.feature_blend]);
        for blend in blends.chain(map.tiles.iter().map(|t| t.blend)) {
            additive |= blend == Blend::Add;
            blend_tones |= blend.is_tones();
        }
        feature_blend |= map.layers.iter().any(|l| !l.feature_blend.is_normal());
        // What an Earth Engine layer shows (#5550), which an older reader would save it without:
        // once its map expired nothing could make it again, nor say where a raster's cells came from.
        earth_engine |= map.tiles.iter().any(|t| t.earth_engine.is_some()) || map.layers.iter().any(earth_engine_source);
        ascii_crs |= map.layers.iter().any(ascii_grid_crs);
        tiff_crs |= map.layers.iter().any(geotiff_crs);
        undef_kept |= map.layers.iter().any(grads_undef_kept);
        grid_picked |= map.layers.iter().any(grads_grid_picked);
        // An older reader doesn't know the MGRS graticule (#1042 piece 8): it refuses the
        // project by name rather than failing to read the type.
        mgrs |= map.graticule_type == rustgis_map::graticule::GraticuleType::Mgrs;
        // Nor the graticule drawn over the layers or in a color of its own: it would save them away.
        on_top |= map.graticule_on_top;
        grid_color |= map.graticule_color.is_some();
        // A snapping target saved other than as it starts (#4876), which an older reader would save away.
        snap_modes |= map.editing.snapping.modes_changed();
        if let Some(t) = &map.view.terrain {
            block |= t.block.is_some();
            // A round block (#2318), which an older reader would draw and save as a box; one cut
            // to polygons, which a reader of round blocks only couldn't read.
            shape |= t.block.as_ref().is_some_and(|b| !b.shape.is_box());
            polygon |= t.block.as_ref().is_some_and(|b| matches!(b.shape, rustgis_map::view::BlockShape::Polygon { .. }));
            water |= t.water.is_some();
            // A shore band other than the default, which an older reader would save away.
            shore |= t.water.as_ref().is_some_and(|w| w.shore != rustgis_map::view::WATER_SHORE);
            // The water in a block's walls (#2317), which an older reader would save away.
            block_water |= t.block.as_ref().is_some_and(|b| b.water.is_some());
            // Its bed read from a raster (#2434), which an older reader would save away.
            bed |= t.block.as_ref().and_then(|b| b.water.as_ref()).is_some_and(|w| w.bed.is_some());
            // The layer a block's walls are coloured by (#2173), which an older reader would save away.
            walls_layer |= t.block.as_ref().is_some_and(|b| b.walls_layer.is_some());
            // The band along their top (#2607), which an older reader would save away.
            walls_top |= t.block.as_ref().is_some_and(|b| b.walls_top.is_some());
        }
        relief |= map.layers.iter().any(relief_effects);
        light |= map.layers.iter().any(relief_light);
        soft |= map.layers.iter().any(sets_shadow_softness);
        aerial |= map.layers.iter().any(sets_aerial);
        terrain_type |= map.layers.iter().any(sets_terrain_type);
        flats |= map.layers.iter().any(sets_flats);
        generalize |= map.layers.iter().any(sets_generalize);
        raster_class_style |= map.layers.iter().any(sets_raster_class_style);
        light_color |= map.layers.iter().any(colours_light);
        tone_curve |= map.layers.iter().any(sets_tone_curve);
        adapt |= map.layers.iter().any(sets_adapt);
        z_scaling |= map.layers.iter().any(sets_z_adjust);
        tones |= map.layers.iter().any(sets_tones);
        texture |= map.layers.iter().any(sets_texture);
        hachured |= map.layers.iter().any(sets_rock_hachures);
        color_stops |= map.layers.iter().any(sets_color_stops);
        sized |= map.layers.iter().any(|layer| layer.size_by.is_some());
        widths |= map.layers.iter().any(sizes_lines);
        heat |= map.layers.iter().any(heat_map);
        clustered |= map.layers.iter().any(clusters);
        merged |= map.layers.iter().any(|l| l.merged);
        inverted |= map.layers.iter().any(|l| l.inverted);
        displacing |= map.layers.iter().any(displaced);
        centre_outline |= map.layers.iter().any(outlines_centre);
        pictures |= map.layers.iter().any(Layer::has_picture_markers);
        svg |= map.layers.iter().any(|layer| layer.any_picture(svg_picture));
        zarr |= map.layers.iter().any(zarr_window);
        rows |= map.layers.iter().any(grib_rows);
        native |= map.layers.iter().any(|layer| held_natively(&layer.dataset));
        crs_block |= map.layers.iter().any(|layer| has_crs_block(&layer.dataset));
        polygon_on_left |= map.layers.iter().any(|layer| layer.dataset.polygon_on_left);
        heights = heights || map.layers.iter().any(saves_heights);
        raster_mask |= map.layers.iter().any(|layer| layer.raster_mask.is_some());
        shadow |= map.layers.iter().any(|layer| layer.shadow.is_some());
        glow |= map.layers.iter().any(|layer| layer.glow.is_some());
        joins |= map.layers.iter().any(|layer| !layer.joins.is_empty());
        not_whole |= map.layers.iter().any(gpkg_not_whole);
        tone |= map.layers.iter().any(|layer| layer.tone.is_some()) || map.tiles.iter().any(|t| t.tone.is_some());
        tone_mask |= map.layers.iter().map(|l| &l.tone).chain(map.tiles.iter().map(|t| &t.tone)).flatten().any(|t| t.mask.is_some());
        credit |= map.layers.iter().any(|layer| layer.credit.is_some());
        credit_sources |= map.layers.iter().any(|layer| !layer.credit_sources.is_empty());
        exclusions |= map.layers.iter().any(|layer| !layer.exclusions.is_empty());
        scaled |= map.layers.iter().any(raster_scaled) || map.tiles.iter().any(tile_scaled);
        public_dates |= map.tiles.iter().any(tile_public_dates);
        oriented |= map.layers.iter().any(scan_exif);
        fitted |= map.layers.iter().any(scan_fit);
        turned |= map.layers.iter().any(scan_turn);
        class_order |= map.layers.iter().any(|layer| keeps_class_order(&layer.renderer));
        headed |= map.layers.iter().any(|layer| has_heading(&layer.renderer));
        normalized |= map.layers.iter().any(|layer| layer.renderer.normalization().is_some());
        classes_off |= map.layers.iter().any(|layer| layer.renderer.has_off());
        fill_levels |= map.layers.iter().any(Layer::keeps_fill_levels);
        arrows |= map.layers.iter().any(Layer::draws_arrows);
        gradients |= map.layers.iter().any(Layer::has_stroke_gradients);
        gradient_expressions |= map.layers.iter().any(|layer| layer.symbol_by.sets_gradient());
        legend_values |= map.layers.iter().any(chooses_legend_values);
        shared |= shares_embedded_files(map);
        legends |= map.tiles.iter().any(|tile| {
            tile.legends.iter().any(|legend| rustgis_data::login_address::inner(&legend.url).len() > rustgis_map::tiles::MAX_LEGEND_URL)
        });
    }
    [
        (block, "terrain-block"),
        (shape, "terrain-block-shape"),
        (polygon, "terrain-block-polygon"),
        (water, "terrain-water"),
        (shore, "terrain-water-shore"),
        (block_water, "terrain-block-water"),
        (bed, "terrain-block-water-bed"),
        (walls_layer, "terrain-block-walls-layer"),
        (walls_top, "terrain-block-walls-top"),
        (relief, "shaded-relief-effects"),
        (light, "shaded-relief-light"),
        (soft, "shaded-relief-shadow-softness"),
        (aerial, "shaded-relief-aerial"),
        (terrain_type, "shaded-relief-terrain-type"),
        (flats, "shaded-relief-flats"),
        (generalize, "shaded-relief-generalize"),
        (raster_class_style, "raster-class-style"),
        (light_color, "shaded-relief-light-color"),
        (tone_curve, "raster-tone-curve"),
        (adapt, "shaded-relief-adapt"),
        (z_scaling, "shaded-relief-z-scaling"),
        (tones, "shaded-relief-tones"),
        (texture, "shaded-relief-texture"),
        (hachured, "shaded-relief-rock-hachures"),
        (color_stops, super::RASTER_COLOR_STOPS),
        (legends, "normalized-legend-urls"),
        (sized, super::SIZE_BY_CAPABILITY),
        (widths, super::LINE_WIDTH_BY_CAPABILITY),
        (heat, super::HEAT_MAP),
        (clustered, super::POINT_CLUSTERS),
        (merged, super::FEATURES_MERGED),
        (inverted, super::POLYGONS_INVERTED),
        (displacing, super::POINT_DISPLACEMENT),
        (centre_outline, super::DISPLACEMENT_CENTRE_OUTLINE),
        (pictures, "picture-markers"),
        (svg, "svg-markers"),
        (zarr, "zarr-window"),
        (rows, "grib-rows-source"),
        (raster_mask, "layer-raster-mask"),
        (shadow, "layer-shadow"),
        (glow, "layer-glow"),
        (joins, "layer-joins"),
        (not_whole, super::GPKG_NOT_WHOLE),
        (tone, "layer-tone"),
        (tone_mask, "layer-tone-mask"),
        (credit, "layer-credit"),
        (credit_sources, "layer-credit-sources"),
        (exclusions, super::ATTENTION_EXCLUSIONS),
        (scaled, "raster-scaled"),
        (public_dates, "tile-public-dates"),
        (oriented, "scan-exif"),
        (fitted, "scan-fit"),
        (turned, "scan-turn"),
        (class_order, UNIQUE_KEEP_ORDER),
        (headed, super::UNIQUE_HEADING),
        (normalized, super::GRADUATED_NORMALIZATION),
        (classes_off, super::CLASSES_OFF),
        (fill_levels, super::FILL_LEVELS),
        (arrows, super::LINE_ARROWS),
        (gradients, super::LINE_GRADIENTS),
        (gradient_expressions, super::LINE_GRADIENT_EXPRESSIONS),
        (legend_values, super::SIZE_LEGEND_VALUES),
        (guided, "label-guide"),
        (weighed, "label-weight"),
        (obstructing, "label-obstacles"),
        (cleared, "label-clearance"),
        (deduped, "label-duplicates"),
        (stacked, "label-stack"),
        (shrunk, "label-shrink"),
        (overrunning, "label-overrun"),
        (along, "label-along-line"),
        (repelling, "label-repel"),
        (repelling, "label-repel-breaks"),
        (callouts_from, "label-callout-from"),
        (ranked, "label-priority"),
        (callout_lines, "label-callout-line"),
        (crisp, "tile-resampling"),
        (tile_mask, "tile-mask"),
        (additive, super::BLEND_ADD),
        (feature_blend, super::FEATURE_BLEND),
        (blend_tones, super::BLEND_TONES),
        (earth_engine, "earth-engine-source"),
        (style_file, "tile-style-file"),
        (offline_area_id, "offline-map-area-id"),
        (paper, "blank-paper"),
        (native, super::NATIVE_COORDINATES),
        (crs_block, super::CRS_BLOCK),
        (polygon_on_left, super::POLYGON_ON_LEFT),
        (heights, super::FEATURE_HEIGHTS),
        (dbf_encoding, super::DBF_ENCODING),
        (field_time_zone, super::FIELD_TIME_ZONE),
        (lidar_crs, super::LIDAR_CRS_OVERRIDE),
        (parquet_columns, super::PARQUET_COLUMNS),
        (parquet_crs, super::PARQUET_CRS_OVERRIDE),
        (parquet_geometry, super::PARQUET_GEOMETRY_COLUMN),
        (mgrs, "graticule-mgrs"),
        (on_top, "graticule-on-top"),
        (grid_color, "graticule-color"),
        (snap_modes, "snapping-modes"),
        (shared, "raster-shared-files"),
        (ascii_crs, "ascii-grid-crs"),
        (tiff_crs, "geotiff-crs"),
        (undef_kept, "grads-undef-kept"),
        (grid_picked, "grads-grid"),
        (keyframe_turn, super::KEYFRAME_TURN),
        (empty_group_order, super::EMPTY_GROUP_ORDER),
        (themes, super::MAP_THEMES),
    ]
    .into_iter()
    .filter_map(|(used, name)| used.then_some(name))
    .collect()
}

/// Whether saving `project` serializes any [`rustgis_data::raster::Crs`] for which `pred` holds
/// (such as [`rustgis_data::raster::Crs::needs_wkt`], one requiring `crs-wkt`), inspected
/// directly across all `Crs`-bearing fields without double-serializing the project.
/// The project's own fields, and those of each `Layer` and `SourceLayer`, are destructured
/// exhaustively, so a field added there is a compile error until it is looked at. The containers
/// those match with `_` (layouts, reports, models, a layer's raster or database link, …) are
/// assumed to hold no `Crs`-typed field: their coordinate systems are strings or
/// `#[serde(skip)]`. `crs_wkt_direct_walk_matches_saves_wkt_across_all_fields` checks the walk
/// against [`rustgis_data::raster::crs::saves_wkt`].
fn project_any_saved_crs(project: &Project, pred: impl Fn(rustgis_data::raster::Crs) -> bool + Copy) -> bool {
    let Project {
        first_layer: _,
        removed_shared: _,
        read_notices: _,
        styles_unread: _,
        unread_rasters: _,
        converted_tile_settings: _,
        halos_unread: _,
        turns_dropped: _,
        format: _,
        name: _,
        origin_id: _,
        field_origin: _,
        given: _,
        maps,
        active_map: _,
        tables,
        next_table_id: _,
        gp_history: _,
        layouts: _,
        open_layout: _,
        folders: _,
        styles: _,
        ramps: _,
        tasks: _,
        gp_env,
        models: _,
        model_revisions: _,
        workspaces,
        link_views: _,
        thumbnail: _,
        jobs: _,
        offline_areas,
        reports: _,
        presentations: _,
        notebooks: _,
        dl_models: _,
        shared: _,
        data_stores: _,
        coordinate_system,
        crs_from_first_layer: _,
    } = project;
    let super::GpEnvironment { extent: _, cell_size: _, projected } = gp_env;
    coordinate_system.is_some_and(pred)
        || projected.is_some_and(|p| {
            let super::ProjectedCells { crs, cell_size: _ } = p;
            pred(crs)
        })
        || workspaces.iter().any(|w| {
            let crate::cmd::imagery::Workspace { name: _, kind: _, images: _, cell_size: _, crs, projected_cell_size: _, method: _ } = w;
            crs.is_some_and(pred)
        })
        || tables.iter().any(|t| {
            let super::Table { id: _, dataset, definition_query: _, instance_id: _, selection: _ } = t;
            dataset.any_saved_crs(pred)
        })
        || maps.iter().any(|m| m.any_saved_crs(pred))
        || offline_areas.iter().any(|a| {
            let super::OfflineArea {
                id: _,
                name: _,
                map: _,
                extent: _,
                created: _,
                synced: _,
                generation: _,
                returned: _,
                ids: _,
                conflicts: _,
                data,
            } = a;
            data.any_saved_crs(pred)
        })
}

/// Whether `map` holds or shows a local engineering drawing (#1971), which an older reader can't
/// read: its projection, a saved system of a layer, or a raster's system (read, or given as text
/// to read it in again).
fn uses_engineering(map: &Map) -> bool {
    use rustgis_data::raster::Crs;
    map.projection == rustgis_map::Projection::Engineering
        || map.any_saved_crs(|c| c == Crs::Engineering)
        || map.layers.iter().any(layer_raster_is_engineering)
}

/// Whether `layer` is a raster in a local engineering system, read or given as text.
fn layer_raster_is_engineering(layer: &Layer) -> bool {
    layer.raster.as_ref().is_some_and(|r| {
        r.preview_ok("checking coordinate system metadata").is_some_and(|d| d.crs == rustgis_data::raster::Crs::Engineering)
            || r.crs.as_deref().is_some_and(rustgis_data::raster::Crs::names_engineering)
    })
}

#[derive(Serialize)]
struct Item<'a, T> {
    format: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    requires: Vec<&'static str>,
    #[serde(flatten)]
    value: &'a T,
}

/// A map file has its own header, independent of the project it came from.
#[cfg(test)]
pub(crate) fn map_file_bytes(map: &Map) -> Result<Vec<u8>, String> {
    map_file_within(map, Output::UNLIMITED)
}

/// The map file of `map`, with its own header, for the file `out` describes.
pub(crate) fn map_file_within(map: &Map, out: Output<'_>) -> Result<Vec<u8>, String> {
    out.json(&Item { format: FORMAT, requires: map_file_requires(map), value: map })
}

/// What a map file's header requires for `map`.
fn map_file_requires(map: &Map) -> Vec<&'static str> {
    let mut requires = map_capabilities([map]);
    if map.any_saved_crs(rustgis_data::raster::Crs::needs_wkt) {
        requires.push("crs-wkt");
    }
    if uses_engineering(map) {
        requires.push(super::ENGINEERING_CRS);
    }
    requires
}

/// A layout file has its own header, as a map file has: what its elements use, as the project
/// holding it requires for them (#2277). Indented, as layout files have always been written. No
/// `crs-wkt`: a layout holds no coordinate system, only a measured grid's as text.
/// `layout` as a layout file. Its frames' maps (`maps`) aren't saved with it, but tell a colorbar
/// of a vector layer's classes, which requires `layout-colorbar-classes` (#5197).
pub(crate) fn layout_file_within(layout: &rustgis_map::layout::Layout, maps: &[Map], out: Output<'_>) -> Result<Vec<u8>, String> {
    let layouts = std::slice::from_ref(layout);
    let mut requires = layout_capabilities(layouts);
    if colorbars_of_classes(layouts, maps) {
        requires.push(COLORBAR_CLASSES);
    }
    out.json_pretty(&Item { format: FORMAT, requires, value: layout })
}

/// A layout colorbar of a vector layer's Graduated Colors classes (#5197): an older reader takes
/// rasters only, and draws an empty placeholder.
const COLORBAR_CLASSES: &str = "layout-colorbar-classes";

/// Whether a colorbar of `layouts` names a vector layer of its frame's map, among `maps`, that it
/// can show ([`COLORBAR_CLASSES`]): one it can't is drawn as a placeholder by any reader. A saved command naming one needs no capability: an older reader
/// refuses it, saying it has no raster layer of that name.
fn colorbars_of_classes(layouts: &[rustgis_map::layout::Layout], maps: &[Map]) -> bool {
    use rustgis_map::layout::ElementKind;
    layouts.iter().any(|l| {
        l.elements.iter().any(|e| {
            let ElementKind::Colorbar { frame, layer: Some(name), .. } = &e.kind else { return false };
            let Some(ElementKind::MapFrame { map, .. }) = l.element(*frame).map(|f| &f.kind) else { return false };
            maps.iter()
                .find(|m| m.name.eq_ignore_ascii_case(map))
                .and_then(|m| m.layer_by_name(name))
                .is_some_and(|l| !l.is_raster() && rustgis_map::layout::colorbar_shows(l))
        })
    })
}

/// What the elements of `layouts` use that an older reader would draw without and save again
/// without: the project requires it for its layouts, and a layout file for its own.
fn layout_capabilities(layouts: &[rustgis_map::layout::Layout]) -> Vec<&'static str> {
    let elements = || layouts.iter().flat_map(|l| &l.elements);
    [
        (elements().any(|e| e.background.is_some()), "layout-element-background"),
        (elements().any(|e| e.kind.ink().is_some()), "layout-element-ink"),
        (elements().any(wraps), "layout-element-wrap"),
        (elements().any(text_blocks), "layout-text-block"),
        (elements().any(justifies), "layout-text-justify"),
        (elements().any(|e| e.kind.flow_polygon().is_some()), "layout-text-polygon"),
        (elements().any(marks), "layout-text-markup"),
        (elements().any(sizes_parts), "layout-text-markup-size"),
        (elements().any(literal), "layout-text-literal"),
        (elements().any(curves), "layout-curved-lines"),
        (elements().any(charts_data), "layout-chart-data"),
        (elements().any(charts_look), "layout-chart-look"),
        (elements().any(charts_classes), "layout-chart-classes"),
        (elements().any(charts_stack), "layout-chart-stack"),
        (elements().any(charts_facing), "layout-chart-facing"),
        (elements().any(charts_outlined), "layout-chart-outline"),
        (elements().any(charts_treemap), "layout-chart-treemap"),
        (elements().any(charts_percent), "layout-chart-percent"),
        (elements().any(charts_range), "layout-chart-range"),
        (elements().any(tables_with_a_look), "layout-table-look"),
        (elements().any(tables_with_rows), "layout-table-rows"),
        (elements().any(tables_in_frame), "layout-table-in-frame"),
        (elements().any(colorbars_with_labels), "layout-colorbar-labels"),
        (elements().any(north_arrows_with_font), "layout-north-arrow-font"),
        (elements().any(scale_bars_with_font), "layout-scale-bar-font"),
        (elements().any(scale_bars_with_halo), "layout-scale-bar-halo"),
        (elements().any(scale_bars_with_division_value), "layout-scale-bar-division-value"),
        (elements().any(north_arrows_with_halo), "layout-north-arrow-halo"),
        (elements().any(north_arrows_with_svg), "layout-north-arrow-svg"),
        (elements().any(texts_with_halo), "layout-text-halo"),
        (elements().any(texts_with_outline), "layout-text-outline"),
        (elements().any(texts_with_hatch), "layout-text-hatch"),
        (elements().any(legends_with_halo), "layout-legend-halo"),
        (elements().any(turned_elements), "layout-element-rotation"),
        (elements().any(grids_with_halo), "layout-grid-halo"),
        (elements().any(grids_with_labels_outside), "layout-grid-labels-outside"),
        (elements().any(grids_with_step_y), "layout-grid-step-y"),
        (elements().any(several_grids), "layout-multi-grid"),
        (elements().any(|e| e.kind.has_custom_border()), "layout-frame-border"),
        (elements().any(|e| e.kind.has_sections()), "layout-section"),
        (elements().any(|e| e.kind.is_profile()), "layout-profile"),
        (elements().any(uses_section_line), "layout-section-line"),
        (elements().any(uses_profile_fills), "layout-profile-fills"),
        (elements().any(uses_section_scale), "layout-section-scale"),
        (elements().any(uses_profile_highlight), "layout-profile-highlight"),
        (elements().any(is_bivariate), "layout-bivariate"),
        (elements().any(has_bivariate_shares), "layout-bivariate-shares"),
        (elements().any(|e| e.kind.has_custom_text_size()), "layout-text-size"),
        (elements().any(|e| e.anchor.is_some()), "layout-element-anchor"),
        (elements().any(|e| e.shadow.is_some()), "layout-element-shadow"),
        (elements().any(ellipse_shadow), "layout-ellipse-shadow"),
        (elements().any(frame_picture_text_shadow), super::FRAME_PICTURE_TEXT_SHADOW),
        (elements().any(legends_fitting), "layout-legend-fit"),
        (elements().any(legend_labels_classes), "layout-legend-class-labels"),
        (elements().any(legend_hides_classes), "layout-legend-hidden-classes"),
        (elements().any(legend_has_headings), "layout-legend-headings"),
        (elements().any(legend_details_classes), "layout-legend-class-titles"),
        (elements().any(legend_has_patches), "layout-legend-patches"),
        (elements().any(legend_counts_features), "layout-legend-counts"),
        (elements().any(legend_subtitle_features), "layout-legend-subtitle"),
        (elements().any(legend_patch_features), "layout-legend-patch-size"),
        (elements().any(legend_patch_shape_features), "layout-legend-patch-shape"),
        (elements().any(legend_line_patch_features), "layout-legend-line-patch"),
        (elements().any(legend_scaling_features), "layout-legend-scaling"),
        (elements().any(legend_wrap_features), "layout-legend-wrap"),
        (elements().any(legends_with_font), "layout-legend-font"),
        (elements().any(legends_with_styles), "layout-legend-level-style"),
        (elements().any(legends_with_sized_levels), "layout-legend-level-size"),
        (elements().any(legend_nested_sizes_features), "layout-legend-nested-sizes"),
        (elements().any(extent_indicators_features), "layout-extent-indicators"),
        (elements().any(extent_numbers_features), "layout-extent-numbers"),
        (elements().any(hide_graticule_features), "layout-map-graticule"),
        (elements().any(frame_theme_features), "layout-frame-theme"),
        (elements().any(extent_fill_features), "layout-extent-fill"),
        (elements().any(frame_layer_shape_features), "layout-frame-layer-shape"),
        (elements().any(frame_shape_buffer_features), "layout-frame-shape-buffer"),
        (elements().any(frame_shape_selected_features), "layout-frame-shape-selected"),
        (elements().any(legend_orders_layers), "layout-legend-order"),
        (elements().any(legend_breaks_columns), "layout-legend-column-breaks"),
        (elements().any(legend_in_one_row), "layout-legend-one-row"),
        (elements().any(pictures_with_files), "layout-picture-source"),
        (elements().any(clipped_pictures), "layout-picture-clip"),
        (elements().any(bar_details), "layout-scale-bar-details"),
        (layouts.iter().any(|l| l.paper.is_some()), "layout-page-color"),
        (layouts.iter().any(|l| l.day_first_date), "layout-day-first-date"),
        (elements().any(text_statistics), "layout-text-statistics"),
    ]
    .into_iter()
    .filter_map(|(used, name)| used.then_some(name))
    .collect()
}

/// A layer file keeps the same renderer capabilities as the layer saved inside a project.
#[cfg(test)]
pub(crate) fn layer_file_bytes(layer: &Layer) -> Result<Vec<u8>, String> {
    layer_file_within(layer, Output::UNLIMITED)
}

/// The layer file of `layer`, with the same renderer capabilities as the layer saved inside a
/// project, for the file `out` describes.
pub(crate) fn layer_file_within(layer: &Layer, out: Output<'_>) -> Result<Vec<u8>, String> {
    out.json(&Item { format: FORMAT, requires: layer_file_requires(layer), value: layer })
}

/// A style file: the bare list of styles, as style files have always been written, or, when a
/// style uses something an older reader would apply it without ([`style_capabilities`]), that
/// list under `styles` with a header, `format` and `requires`. A release that checks a style
/// file's header refuses one requiring what it doesn't know, naming it; an older one refuses it as
/// not a list. Either way none applies the styles without what they use.
pub(crate) fn style_file_within(styles: &[super::StyleItem], out: Output<'_>) -> Result<Vec<u8>, String> {
    let requires = style_capabilities(styles);
    if requires.is_empty() {
        return out.json(&styles);
    }
    #[derive(Serialize)]
    struct StyleFile<'a> {
        format: u32,
        requires: Vec<&'static str>,
        styles: &'a [super::StyleItem],
    }
    out.json(&StyleFile { format: FORMAT, requires, styles })
}

/// The styles of the style file in `text`, a bare list or one under `styles` with a header
/// ([`style_file_within`]), once its header is checked ([`crate::project::check_format`]). An
/// object without `format` isn't one: only the list is a style file without a header.
pub(crate) fn style_file_items(text: &str) -> Result<Vec<super::StyleItem>, String> {
    crate::project::check_format(text, "style file")?;
    let not_one = |e: serde_json::Error| format!("not a RustGIS style file: {e}");
    if text.trim_start().starts_with('[') {
        return serde_json::from_str(text).map_err(not_one);
    }
    #[derive(Deserialize)]
    struct StyleFile {
        // Required; its value is checked by `check_format`.
        #[serde(rename = "format")]
        _format: serde::de::IgnoredAny,
        styles: Vec<super::StyleItem>,
    }
    serde_json::from_str::<StyleFile>(text).map(|file| file.styles).map_err(not_one)
}

/// What a layer file's header requires for `layer`.
fn layer_file_requires(layer: &Layer) -> Vec<&'static str> {
    let mut requires = layer_capabilities(layer);
    if layer.any_saved_crs(rustgis_data::raster::Crs::needs_wkt) {
        requires.push("crs-wkt");
    }
    if layer.any_saved_crs(|c| c == rustgis_data::raster::Crs::Engineering) || layer_raster_is_engineering(layer) {
        requires.push(super::ENGINEERING_CRS);
    }
    requires
}

/// A layer file holding a group (#2870): `groups` and their `layers`, requiring `layer-group`,
/// `empty-group-order` when any saved group carries a `before` anchor (#4065), and what each
/// layer requires in a layer file of its own, each once.
pub(crate) fn group_file_within(groups: &[rustgis_map::LayerGroup], layers: &[Layer], out: Output<'_>) -> Result<Vec<u8>, String> {
    #[derive(Serialize)]
    struct GroupFile<'a> {
        format: u32,
        requires: Vec<&'static str>,
        groups: &'a [rustgis_map::LayerGroup],
        layers: &'a [Layer],
    }
    out.json(&GroupFile { format: FORMAT, requires: group_file_requires(groups, layers), groups, layers })
}

/// What a group file's header requires for its `groups` and `layers`:
/// [`crate::cmd::group_file::LAYER_GROUP`], [`super::EMPTY_GROUP_ORDER`] when any group has a
/// `before` anchor, and what each layer requires in a layer file of its own, each once.
fn group_file_requires(groups: &[rustgis_map::LayerGroup], layers: &[Layer]) -> Vec<&'static str> {
    let mut requires = vec![crate::cmd::group_file::LAYER_GROUP];
    if groups.iter().any(|g| g.before.is_some()) {
        requires.push(super::EMPTY_GROUP_ORDER);
    }
    for l in layers {
        for name in layer_file_requires(l) {
            if !requires.contains(&name) {
                requires.push(name);
            }
        }
    }
    requires
}

fn command_uses_dbf_encoding(id: &str, params: &Value) -> bool {
    use crate::cmd::layer::{dbf_encoding, takes_dbf_encoding, url_may_take_dbf_encoding};
    let text = |key| params.get(key).and_then(Value::as_str);
    match id {
        "script.run" => return text("script").is_some_and(|s| script_uses(s, command_uses_dbf_encoding)),
        "layer.addData" if text("path").is_some_and(takes_dbf_encoding) => {}
        "layer.addDataBytes" if text("fileName").and_then(crate::cmd::raster::bytes_file_name).is_some_and(takes_dbf_encoding) => {}
        "layer.addUrl" if text("url").map(str::trim).is_some_and(url_may_take_dbf_encoding) => {}
        "layer.addDownload" if url_may_take_dbf_encoding(text("url").unwrap_or("data")) => {}
        _ => return false,
    }
    dbf_encoding(params).is_ok_and(|encoding| encoding.is_some())
}

/// A saved `edit.fieldTimeZone` that sets a zone: an older version has no such command, and would
/// run the steps after it with the date-times taken as UTC.
fn command_sets_field_time_zone(id: &str, params: &Value) -> bool {
    let text = |key| params.get(key).and_then(Value::as_str);
    match id {
        "script.run" => text("script").is_some_and(|s| script_uses(s, command_sets_field_time_zone)),
        "edit.fieldTimeZone" => text("zone").is_some_and(|z| !z.trim().is_empty()),
        _ => false,
    }
}

fn command_uses_lidar_crs_override(id: &str, params: &Value) -> bool {
    use crate::cmd::layer::url_may_supply_lidar;
    use rustgis_data::lidar::is_lidar_name;

    let text = |key| params.get(key).and_then(Value::as_str);
    let lidar = match id {
        "script.run" => return text("script").is_some_and(|s| script_uses(s, command_uses_lidar_crs_override)),
        "layer.addData" => text("path").is_some_and(rustgis_data::vpc::is_cloud_path),
        "layer.addDataBytes" => text("fileName").and_then(crate::cmd::raster::bytes_file_name).is_some_and(is_lidar_name),
        "layer.addUrl" => text("url").map(str::trim).is_some_and(url_may_supply_lidar),
        "layer.addDownload" => url_may_supply_lidar(text("url").unwrap_or("data")),
        _ => false,
    };
    lidar && text("crs").is_some_and(|crs| !crs.trim().is_empty())
}

/// A command adding a GeoParquet layer that keeps nested `columns` (#3889), Overture's types
/// that read some by default included.
fn command_uses_parquet_columns(id: &str, params: &Value) -> bool {
    let asked = || params.get("columns").and_then(Value::as_array).is_some_and(|c| !c.is_empty());
    match id {
        "script.run" => params.get("script").and_then(Value::as_str).is_some_and(|s| script_uses(s, command_uses_parquet_columns)),
        "layer.addData" | "layer.addDataBytes" | "layer.addUrl" | "layer.addDownload" => asked(),
        "overture.add" if params.get("tiles").and_then(crate::cmd::bool_value) == Some(true) => false,
        "overture.add" if params.get("columns").is_some_and(|c| !c.is_null()) => asked(),
        "overture.add" => {
            let text = |key| params.get(key).and_then(Value::as_str);
            text("theme")
                .and_then(|t| crate::render::rustgis_tiles::overture::theme_type(t, text("type")).ok())
                .is_some_and(|(_, ty)| !crate::render::rustgis_tiles::overture::default_columns(ty).is_empty())
        }
        _ => false,
    }
}

/// A command adding a GeoParquet layer read in a coordinate system it was given (`crs`).
fn command_uses_parquet_crs_override(id: &str, params: &Value) -> bool {
    let text = |key| params.get(key).and_then(Value::as_str);
    let parquet = match id {
        "script.run" => return text("script").is_some_and(|s| script_uses(s, command_uses_parquet_crs_override)),
        "layer.addData" => text("path").is_some_and(crate::cmd::layer::is_parquet_name),
        // Uploaded names are trimmed to their leaf by the importer; replay must use the same name.
        "layer.addDataBytes" => {
            text("fileName").and_then(crate::cmd::raster::bytes_file_name).is_some_and(crate::cmd::layer::is_parquet_name)
        }
        // An address that names no format may serve a GeoParquet, named by its contents; a plain
        // download without an address is named "data", whose contents are sniffed.
        "layer.addUrl" => text("url").map(str::trim).is_some_and(crate::cmd::layer::url_may_be_parquet),
        "layer.addDownload" => crate::cmd::layer::url_may_be_parquet(text("url").unwrap_or("data")),
        _ => false,
    };
    parquet && text("crs").is_some_and(|crs| !crs.trim().is_empty())
}

/// `layer.addData` or `layer.addDataBytes` naming a GeoParquet's geometry column (`"layer"`).
fn command_uses_parquet_geometry_column(id: &str, params: &Value) -> bool {
    let text = |key| params.get(key).and_then(Value::as_str);
    let parquet = match id {
        "script.run" => return text("script").is_some_and(|s| script_uses(s, command_uses_parquet_geometry_column)),
        "layer.addData" => text("path").is_some_and(crate::cmd::layer::is_parquet_name),
        "layer.addDataBytes" => {
            text("fileName").and_then(crate::cmd::raster::bytes_file_name).is_some_and(crate::cmd::layer::is_parquet_name)
        }
        _ => false,
    };
    parquet && text("layer").is_some_and(|layer| !layer.trim().is_empty())
}

/// Only executable export options require the capability, not fields in unrelated data.
/// Models and web tools run analysis tools, so cannot execute share.exportTable.
fn command_uses_table_export_order(id: &str, params: &serde_json::Value) -> bool {
    match id {
        "share.exportTable" => ["sort", "limit"].iter().any(|key| params.get(key).is_some_and(|value| !value.is_null())),
        "script.run" => {
            params.get("script").and_then(serde_json::Value::as_str).is_some_and(|s| script_uses(s, command_uses_table_export_order))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    /// Whether a saved step `id` with `params` requires `capability`, as a saved model's step does.
    fn requires(capability: &str, id: &str, params: Value) -> bool {
        model_capabilities(&[ModelStep { tool: id.into(), params }], None).contains(&capability)
    }

    #[test]
    fn ascii_grid_commands_guard_the_explicit_system_when_replayed() {
        for (id, params) in [
            ("layer.addData", json!({"path": "grid.ASC", "crs": "EPSG:32630"})),
            ("layer.addDataBytes", json!({"fileName": "grid.asc", "crs": "EPSG:32630"})),
            ("layer.addDataBytes", json!({"fileName": " grid.asc ", "crs": "EPSG:32630"})),
            ("layer.addDataBytes", json!({"fileName": " C:\\uploads\\ grid.ASC ", "crs": "EPSG:32630"})),
            ("layer.addUrl", json!({"url": "https://example.org/coverage?id=1", "crs": "EPSG:2180"})),
            ("layer.addUrl", json!({"url": "https://example.org/grid.asc?token=example", "crs": "EPSG:2180"})),
            ("layer.addUrl", json!({"url": "https://example.org/data.json", "crs": "EPSG:2180"})),
            ("layer.addDataText", json!({"fileName": "grid.asc", "text": "", "crs": "EPSG:32630"})),
            ("layer.addDataText", json!({"fileName": " C:\\uploads\\ grid.ASC ", "text": "", "crs": "EPSG:32630"})),
            ("layer.addDownload", json!({"url": "https://example.org/grid.asc", "crs": "EPSG:32630"})),
            ("layer.addDownload", json!({"url": "https://example.org/coverage?id=1", "crs": "EPSG:2180"})),
            ("layer.addDownload", json!({"id": 1, "crs": "EPSG:2180"})),
            // Cut to 120 characters as the reader cuts it, a long model name is sniffed.
            ("layer.addUrl", json!({"url": format!("https://example.org/{}.city.json", "x".repeat(121)), "crs": "EPSG:2180"})),
            ("script.run", json!({"script": "layer.addData {\"path\":\"grid.asc\",\"crs\":\"EPSG:32630\"}"})),
        ] {
            assert!(requires("ascii-grid-crs", id, params), "{id}");
        }
        for (id, params) in [
            ("layer.addData", json!({"path": "grid.asc"})),
            ("layer.addData", json!({"path": "grid.asc", "crs": "  "})),
            ("layer.addDataBytes", json!({"fileName": "grid.asc", "crs": null})),
            ("layer.addUrl", json!({"url": "https://example.org/data.geojson", "crs": "EPSG:2180"})),
            ("layer.addUrl", json!({"url": "https://example.org/data.pmtiles", "crs": "EPSG:2180"})),
            ("layer.addUrl", json!({"url": "https://example.org/survey.city.json", "crs": "EPSG:2180"})),
            ("layer.addData", json!({"path": "grid.tif", "crs": "EPSG:32630"})),
            ("layer.addDataText", json!({"fileName": "sites.csv", "text": "", "crs": "EPSG:2180"})),
            ("layer.addDownload", json!({"url": "https://example.org/data.geojson", "crs": "EPSG:2180"})),
        ] {
            assert!(!requires("ascii-grid-crs", id, params), "{id}");
        }
    }

    /// A GeoTIFF given its system (#4500) needs a reader that takes it; a scan, or another file,
    /// doesn't.
    #[test]
    fn a_geotiff_given_its_system_requires_the_capability() {
        for (id, params) in [
            ("layer.addData", json!({"path": "local.tif", "crs": "EPSG:31255"})),
            ("layer.addData", json!({"path": "C:/scans/OLD.TIFF", "crs": "EPSG:31255"})),
            ("layer.addDataBytes", json!({"fileName": "local.tif", "data": "", "crs": "EPSG:31255"})),
            ("layer.addUrl", json!({"url": "https://example.org/local.tif?x=1", "crs": "EPSG:31255"})),
            ("script.run", json!({"script": "layer.addData {\"path\":\"local.tif\",\"crs\":\"EPSG:31255\"}"})),
            // An address whose name doesn't say its format may serve a TIFF, named by its contents.
            ("layer.addUrl", json!({"url": "https://example.org/coverage?id=1", "whole": true, "crs": "EPSG:31255"})),
            ("layer.addDownload", json!({"url": "https://example.org/download", "crs": "EPSG:31255"})),
            ("layer.addDownload", json!({"id": 1, "crs": "EPSG:31255"})),
        ] {
            assert!(requires("geotiff-crs", id, params.clone()), "{id} {params}");
        }
        for (id, params) in [
            ("layer.addData", json!({"path": "local.tif"})),
            ("layer.addData", json!({"path": "local.tif", "crs": " "})),
            ("layer.addData", json!({"path": "local.tif", "crs": "EPSG:31255", "as": "scan"})),
            ("layer.addData", json!({"path": "grid.asc", "crs": "EPSG:31255"})),
            ("layer.addUrl", json!({"url": "https://example.org/data.geojson", "crs": "EPSG:31255"})),
            ("layer.addDownload", json!({"url": "https://example.org/grid.asc", "crs": "EPSG:31255"})),
            ("layer.addUrl", json!({"url": "https://example.org/coverage?id=1", "as": "scan", "crs": "EPSG:31255"})),
            ("layer.addDownload", json!({"id": 1})),
        ] {
            assert!(!requires("geotiff-crs", id, params.clone()), "{id} {params}");
        }
    }

    /// The same text opened by several steps at one depth is read once, however many steps open it:
    /// a zip of the same template repeated costs next to nothing to store, so a few steps opening
    /// it at each level would otherwise be read once per way down.
    #[test]
    fn a_text_opened_by_several_steps_is_read_once() {
        let (text, _) =
            Project::from_json(include_str!("../../../schema/fixtures/layout_extent_indicators.rgis")).unwrap().saved_text(None).unwrap();
        let step = |id: &str| json!({"title": "Open", "command": id, "params": {"text": text}});
        let mut inner = serde_json::to_value(Project::default()).unwrap();
        inner["tasks"] = json!([{"name": "Twice", "steps": [step("project.openText"), step("project.fromTemplate")]}]);
        let mut outer = serde_json::to_value(Project::default()).unwrap();
        let open = |text: &Value| json!({"title": "Open", "command": "project.openText", "params": {"text": text.to_string()}});
        outer["tasks"] = json!([{"name": "Again", "steps": [open(&inner), open(&inner), open(&inner)]}]);
        let outer = Project::from_peer_raw(&outer.to_string()).unwrap();
        let reads = OpenedReads::default();
        assert_eq!(outer.required_capabilities_at(0, &reads), ["layout-extent-indicators"]);
        // One entry for each text read: the inner project once, and the template once inside it.
        let read: usize = reads.read.borrow().values().map(|texts| texts.len()).sum();
        assert_eq!(read, 2);
    }

    /// The walk of these two commands reads a project down to [`MAX_OPENED_DEPTH`] levels; at that
    /// depth a step that opens a text requires everything a release knows, so an older one refuses
    /// it rather than drop what it can't see, and a step that opens nothing requires nothing.
    /// Called at a chosen depth: a chain of `text` projects can't be built that deep (each level
    /// escapes the one inside it), and one of base64 zips is the case the limit is for.
    #[test]
    fn the_walk_of_opened_projects_requires_everything_at_its_depth() {
        let (text, _) =
            Project::from_json(include_str!("../../../schema/fixtures/layout_extent_indicators.rgis")).unwrap().saved_text(None).unwrap();
        let at = |depth: usize, id: &str, params: &Value| {
            let found = RefCell::new(Vec::new());
            collect_opened_project(&found, &OpenedReads::default(), depth, id, params);
            found.into_inner()
        };
        let opens = json!({"text": text});
        assert_eq!(at(0, "project.openText", &opens), ["layout-extent-indicators"]);
        assert_eq!(at(MAX_OPENED_DEPTH - 1, "project.openText", &opens), ["layout-extent-indicators"]);
        for (id, params) in
            [("project.openText", &opens), ("project.fromTemplate", &opens), ("project.openText", &json!({"text": "not a project"}))]
        {
            let mut all = at(MAX_OPENED_DEPTH, id, params);
            all.sort_unstable();
            let mut known = crate::project::CAPABILITIES.to_vec();
            known.sort_unstable();
            assert_eq!(all, known, "{id}");
        }
        assert!(at(MAX_OPENED_DEPTH, "project.openText", &json!({})).is_empty(), "no text, nothing opened");
        assert!(at(MAX_OPENED_DEPTH, "layer.remove", &opens).is_empty(), "another command");
    }

    /// A model, a task or a notebook counts a level as a project does: at the depth limit, or past the
    /// budget, a step that gives one requires everything, without reading it.
    #[test]
    fn the_walk_of_opened_models_and_notebooks_shares_the_limits() {
        let mut known = crate::project::CAPABILITIES.to_vec();
        known.sort_unstable();
        let everything = |depth: usize, reads: &OpenedReads, id: &str| {
            let found = RefCell::new(Vec::new());
            collect_opened_project(&found, reads, depth, id, &json!({"text": "{}"}));
            let mut found = found.into_inner();
            found.sort_unstable();
            assert_eq!(found, known, "{id}");
        };
        for id in ["model.import", "task.import", "notebook.open", "style.add", "style.import", "layer.addLayerFile", "map.import"] {
            everything(MAX_OPENED_DEPTH, &OpenedReads::default(), id);
            let reads = OpenedReads::with_budget(1);
            everything(0, &reads, id);
            assert_eq!(reads.bytes.get(), 0, "{id}: not even counted");
        }
    }

    /// A project that `map.import` or `style.import` gives is a document one level down, as one a
    /// template gives is, and a style given by several steps is read once (#3589).
    #[test]
    fn an_inline_item_shares_the_walk() {
        let mut inner = serde_json::to_value(Project::default()).unwrap();
        inner["tasks"] = json!([{"name": "In", "steps": [{"title": "In", "command": "map.import", "params": {"text": "{}"}}]}]);
        let mut known = crate::project::CAPABILITIES.to_vec();
        known.sort_unstable();
        for id in ["map.import", "style.import"] {
            let found = RefCell::new(Vec::new());
            collect_opened_project(&found, &OpenedReads::default(), MAX_OPENED_DEPTH - 1, id, &json!({"text": inner.to_string()}));
            let mut found = found.into_inner();
            found.sort_unstable();
            assert_eq!(found, known, "{id}");
        }
        let (reads, found) = (OpenedReads::default(), RefCell::new(Vec::new()));
        for _ in 0..50 {
            collect_opened_project(&found, &reads, 0, "style.add", &json!({"text": "[]"}));
        }
        assert_eq!(reads.bytes.get(), 2, "the same text is read once");
    }

    /// The same text read as a notebook and as a project requires what each reading requires.
    #[test]
    fn a_text_read_as_two_kinds_of_document_is_read_as_each() {
        let (text, _) =
            Project::from_json(include_str!("../../../schema/fixtures/layout_extent_indicators.rgis")).unwrap().saved_text(None).unwrap();
        let (reads, found) = (OpenedReads::default(), RefCell::new(Vec::new()));
        collect_opened_project(&found, &reads, 0, "notebook.open", &json!({"text": text}));
        assert!(found.take().is_empty(), "as a notebook it holds no command");
        collect_opened_project(&found, &reads, 0, "project.openText", &json!({"text": text}));
        assert_eq!(found.take(), ["layout-extent-indicators"]);
    }

    /// What a saved project requires is a function of the project alone: the same on a computer
    /// with a small memory as on one with a large one, so the bytes a walk may read can't follow
    /// [`crate::project::max_bytes`].
    #[test]
    fn what_a_walk_requires_does_not_follow_the_memory_of_the_computer() {
        let project = |name: &str| {
            let mut project = Project::from_json(include_str!("../../../schema/fixtures/layout_extent_indicators.rgis")).unwrap();
            project.name = name.into();
            project.saved_text(None).unwrap().0
        };
        let (first, second) = (project("first"), project("second"));
        let step = |text: &String| crate::project::TaskStep {
            title: "Open".into(),
            instructions: String::new(),
            command: "project.openText".into(),
            params: json!({"text": text}),
        };
        let tasks =
            vec![crate::project::Task { name: "Open".into(), description: String::new(), steps: vec![step(&first), step(&second)] }];
        let outer = Project { tasks, ..Project::default() };
        // A computer whose projects may hold hardly more than the first text: both are read all the same.
        let small = crate::project::with_max_bytes(first.len() as u64 + 10, || outer.required_capabilities());
        assert_eq!(small, outer.required_capabilities());
        assert_eq!(small, ["layout-extent-indicators"]);
    }

    /// A template that this computer's limit for a file ([`crate::project::max_bytes`]) refuses is
    /// still read: what a project requires can't depend on the computer that saves it, so the limit
    /// of a walk is its own budget.
    #[test]
    fn a_template_over_the_limit_of_this_computer_is_read_all_the_same() {
        use base64::Engine;
        // A text whose length isn't a multiple of 3, so that its base64 is longer than three
        // quarters of a limit the size of the text.
        let (text, _) = (0..4)
            .map(|pad| {
                let mut project = Project::from_json(include_str!("../../../schema/fixtures/layout_extent_indicators.rgis")).unwrap();
                project.name = "p".repeat(pad + 1);
                project.saved_text(None).unwrap()
            })
            .find(|(text, _)| text.len() % 3 != 0)
            .unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(&text);
        let at = |max: Option<u64>| {
            let read = || {
                let found = RefCell::new(Vec::new());
                collect_opened_project(&found, &OpenedReads::default(), 0, "project.fromTemplate", &json!({"data": data}));
                found.into_inner()
            };
            max.map_or_else(read, |max| crate::project::with_max_bytes(max, read))
        };
        assert_eq!(at(None), ["layout-extent-indicators"]);
        assert_eq!(at(Some(text.len() as u64)), ["layout-extent-indicators"]);
    }

    /// A chain of projects each opening the next from base64 `data`, one more than the walk reads,
    /// is read down to the depth limit on a thread with the stack of Windows' main one (1 MiB): a
    /// stack overflow aborts the process, and nothing catches it. The walk has a budget no chain
    /// reaches, so that it is the depth that stops it (a chain this long is more bytes than the
    /// fixed budget).
    #[test]
    fn the_deepest_chain_of_opened_projects_fits_a_small_stack() {
        use base64::Engine;
        let (mut text, _) =
            Project::from_json(include_str!("../../../schema/fixtures/layout_extent_indicators.rgis")).unwrap().saved_text(None).unwrap();
        for _ in 0..=MAX_OPENED_DEPTH {
            let data = base64::engine::general_purpose::STANDARD.encode(&text);
            let step = json!({"title": "Open", "command": "project.fromTemplate", "params": {"data": data}});
            text = with_tasks(json!([{"name": "Open", "steps": [step]}]));
        }
        let outer = Project::from_peer_raw(&text).unwrap();
        let (required, depths) = std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || {
                let reads = OpenedReads::with_budget(u64::MAX);
                let required = outer.required_capabilities_at(0, &reads);
                (required, reads.read.borrow().len())
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(depths, MAX_OPENED_DEPTH, "a text read at each depth, down to the limit");
        let mut required = required;
        required.sort_unstable();
        let mut known = crate::project::CAPABILITIES.to_vec();
        known.sort_unstable();
        assert_eq!(required, known, "past the depth limit a step requires everything");
    }

    /// What the walk asks of a zip doesn't change what the other readers of `inline_text` take: a
    /// package inflates up to `zip::MAX_TOTAL` whatever the limit of this computer for a file.
    #[test]
    fn inline_text_still_inflates_a_package_up_to_the_zip_limit() {
        use base64::Engine;
        let project = Project { name: "x".repeat(200_000), ..Project::default() };
        let (text, _) = project.clone().saved_text(None).unwrap();
        let zip = rustgis_data::zip::write(&[("p.rgis".to_string(), text.clone().into_bytes())]).unwrap();
        let params = json!({"data": base64::engine::general_purpose::STANDARD.encode(zip)});
        let read = crate::project::with_max_bytes(100_000, || crate::cmd::items::inline_text(&params).map(|t| t.map(|t| t.len())));
        assert_eq!(read, Ok(Some(text.len())));
    }

    /// A zip is inflated only within the budget, not up to the 1 GiB a package may hold: a template
    /// that inflates past it is refused as it is read, which the walk takes as one it can't decode.
    #[test]
    fn a_zipped_template_is_inflated_only_within_the_budget() {
        use base64::Engine;
        let mut project = Project { name: "x".repeat(200_000), ..Project::default() };
        let (text, _) = project.saved_text(None).unwrap();
        let zip = rustgis_data::zip::write(&[("p.rgis".to_string(), text.clone().into_bytes())]).unwrap();
        let params = json!({"data": base64::engine::general_purpose::STANDARD.encode(zip)});
        assert!(params["data"].as_str().unwrap().len() < 10_000, "it is small zipped");
        let within = |limit: u64| {
            crate::cmd::items::inline_text_within(&params, limit, usize::try_from(limit).unwrap_or(usize::MAX)).map(|t| t.map(|t| t.len()))
        };
        assert_eq!(within(1 << 30), Ok(Some(text.len())));
        assert!(within(100_000).is_err(), "it inflates past the budget");
    }

    /// A walk reads as many bytes of opened texts as its budget and no more: past that a step that
    /// opens a text requires everything, as at the depth limit, so a chain of templates that each
    /// inflate to a gigabyte can't make a save read them all.
    #[test]
    fn a_walk_reads_only_so_many_bytes() {
        let project = |name: &str| {
            let mut project = Project::from_json(include_str!("../../../schema/fixtures/layout_extent_indicators.rgis")).unwrap();
            project.name = name.into();
            project.saved_text(None).unwrap().0
        };
        let (first, second) = (project("first"), project("second"));
        let (seen, found) = (OpenedReads::with_budget(first.len() as u64 + 10), RefCell::new(Vec::new()));
        collect_opened_project(&found, &seen, 0, "project.openText", &json!({"text": first}));
        assert_eq!(found.take(), ["layout-extent-indicators"], "within the budget");
        collect_opened_project(&found, &seen, 0, "project.openText", &json!({"text": second}));
        let mut all = found.take();
        all.sort_unstable();
        let mut known = crate::project::CAPABILITIES.to_vec();
        known.sort_unstable();
        assert_eq!(all, known, "past it");
    }

    /// A text longer than the whole budget requires everything without being hashed, or read, or
    /// kept: its answer is known, and a hash of a gigabyte would cost more than the walk is meant to.
    #[test]
    fn a_text_longer_than_the_budget_is_not_even_hashed() {
        let (text, _) =
            Project::from_json(include_str!("../../../schema/fixtures/layout_extent_indicators.rgis")).unwrap().saved_text(None).unwrap();
        let (reads, found) = (OpenedReads::with_budget(text.len() as u64 - 1), RefCell::new(Vec::new()));
        collect_opened_project(&found, &reads, 0, "project.openText", &json!({"text": text}));
        let mut all = found.take();
        all.sort_unstable();
        let mut known = crate::project::CAPABILITIES.to_vec();
        known.sort_unstable();
        assert_eq!(all, known, "it requires everything");
        assert!(reads.read.borrow().is_empty(), "and nothing was hashed or kept");
        assert_eq!(reads.bytes.get(), 0, "nor counted");
    }

    /// Once the budget of bytes is spent, a `data` template isn't decoded at all: the count of bytes
    /// read stays where it was, and the step requires everything.
    #[test]
    fn a_walk_that_has_spent_its_bytes_decodes_no_more() {
        use base64::Engine;
        let (first, _) =
            Project::from_json(include_str!("../../../schema/fixtures/layout_extent_indicators.rgis")).unwrap().saved_text(None).unwrap();
        let (seen, found) = (OpenedReads::with_budget(first.len() as u64), RefCell::new(Vec::new()));
        collect_opened_project(&found, &seen, 0, "project.openText", &json!({"text": first}));
        assert_eq!(found.take(), ["layout-extent-indicators"], "within the budget");
        let spent = seen.bytes.get();
        let data = base64::engine::general_purpose::STANDARD.encode(&first);
        collect_opened_project(&found, &seen, 0, "project.fromTemplate", &json!({"data": data}));
        let mut all = found.take();
        all.sort_unstable();
        let mut known = crate::project::CAPABILITIES.to_vec();
        known.sort_unstable();
        assert_eq!(all, known, "the step requires everything");
        assert_eq!(seen.bytes.get(), spent, "and nothing was decoded");
    }

    /// What a walk keeps of the texts it has read is a digest of where each came from, never the
    /// decoded text: a template that inflates to a gigabyte would be held until the walk ends.
    #[test]
    fn a_walk_keeps_no_text_it_has_read() {
        let (text, _) =
            Project::from_json(include_str!("../../../schema/fixtures/layout_extent_indicators.rgis")).unwrap().saved_text(None).unwrap();
        let seen = OpenedReads::default();
        let found = RefCell::new(Vec::new());
        collect_opened_project(&found, &seen, 0, "project.openText", &json!({"text": text}));
        let kept: Vec<(usize, String)> =
            seen.read.borrow().iter().flat_map(|(depth, texts)| texts.keys().map(move |k| (*depth, k.clone()))).collect();
        let digest = rustgis_plugins::package::sha256_hex(text.as_bytes());
        assert_eq!(kept, [(0, format!("Project:text:{digest}"))], "one entry: where the text came from and its SHA-256, not the text");
    }

    /// The text of an empty project holding `tasks`.
    fn with_tasks(tasks: Value) -> String {
        let mut project = serde_json::to_value(Project::default()).unwrap();
        project["tasks"] = tasks;
        project.to_string()
    }

    /// The one-row check of a step that opens an inline project asks only what that project
    /// needs: a raster it names, read in place from a server, is never asked for.
    #[test]
    fn the_one_row_check_of_an_inline_project_reads_nothing_it_names() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let scene = format!("http://{}/one-row/scene.tif", listener.local_addr().unwrap());
        let mut s = crate::Session::new(Project::default());
        s.map_mut().add_raster("Scene".to_string(), rustgis_map::raster::RasterLayer::unread_in_place(scene.clone()));
        s.run("layout.new", &json!({"template": "map"})).unwrap();
        let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id;
        s.run("layout.update", &json!({"element": legend, "oneRow": true})).unwrap();
        let (text, _) = s.project.saved_text(None).unwrap();
        crate::render::rustgis_tiles::cache::allow_named(&scene);
        s.wait_in_place_reads().unwrap();
        while listener.accept().is_ok() {}
        assert!(requires("layout-legend-one-row", "project.openText", json!({"text": text})));
        assert!(requires("layout-legend-one-row", "project.fromTemplate", json!({"text": text})));
        for _ in 0..20 {
            let nothing = listener.accept().err().map(|e| e.kind());
            assert_eq!(nothing, Some(std::io::ErrorKind::WouldBlock), "the raster was read");
            std::thread::sleep(std::time::Duration::from_millis(50)); // test-wait: a read that must not happen signals nothing, so a stray one gets time to arrive
        }
    }

    /// A project's saved step that sets a legend's patch size needs the capability, whichever way
    /// it spells the key; one that sets the default doesn't.
    #[test]
    fn a_saved_step_that_sets_a_patch_size_is_found_in_text_a_project_opens() {
        let opens = |params: Value| {
            let mut project = serde_json::to_value(Project::default()).unwrap();
            project["tasks"] = json!([{"name": "Size", "steps": [{"title": "Size", "command": "layout.update", "params": params}]}]);
            requires("layout-legend-patch-size", "project.openText", json!({"text": project.to_string()}))
        };
        assert!(opens(json!({"element": 1, "patchWidth": 20})));
        assert!(opens(json!({"element": 1, "patchHeight": 12})));
        assert!(!opens(json!({"element": 1, "patchWidth": 16, "patchHeight": 9})));
        assert!(!opens(json!({"element": 1, "subtitle": "a"})));
    }

    /// A session holding what `check` asks for, when `wanted`, beside a raster read in place
    /// from `scene`. Its name passes every check's text pre-filter, so each one loads it.
    fn inline_project_with(capability: &str, wanted: bool, scene: &str) -> Project {
        let base = match capability {
            "shaded-relief-generalize" if wanted => {
                Project::from_json(include_str!("../../../schema/fixtures/shaded_relief_generalize.rgis")).unwrap()
            }
            "shaded-relief-rock-hachures" if wanted => {
                Project::from_json(include_str!("../../../schema/fixtures/shaded_relief_rock_hachures.rgis")).unwrap()
            }
            crate::project::RASTER_COLOR_STOPS if wanted => {
                Project::from_json(include_str!("../../../schema/fixtures/raster_color_stops.rgis")).unwrap()
            }
            "shaded-relief-texture" if wanted => {
                Project::from_json(include_str!("../../../schema/fixtures/shaded_relief_texture.rgis")).unwrap()
            }
            "raster-tone-curve" if wanted => Project::from_json(include_str!("../../../schema/fixtures/raster_tone_curve.rgis")).unwrap(),
            "raster-class-style" if wanted => Project::from_json(include_str!("../../../schema/fixtures/raster_class_style.rgis")).unwrap(),
            "shaded-relief-adapt" if wanted => {
                Project::from_json(include_str!("../../../schema/fixtures/shaded_relief_adapt.rgis")).unwrap()
            }
            "shaded-relief-z-scaling" if wanted => {
                Project::from_json(include_str!("../../../schema/fixtures/shaded_relief_z_scaling.rgis")).unwrap()
            }
            "shaded-relief-tones" if wanted => {
                Project::from_json(include_str!("../../../schema/fixtures/shaded_relief_tones.rgis")).unwrap()
            }
            _ => Project::default(),
        };
        let mut s = crate::Session::new(base);
        s.project.name = r"font generalize extent_numbers one_row obstacle_weight \u0041".to_string();
        s.map_mut().add_raster("Scene".to_string(), rustgis_map::raster::RasterLayer::unread_in_place(scene.to_string()));
        s.run("layout.new", &json!({"template": "map"})).unwrap();
        let element = |s: &crate::Session, code: &str| s.project.layouts[0].elements.iter().find(|e| e.kind.code() == code).unwrap().id;
        match capability {
            "layout-extent-numbers" if wanted => {
                let frame = element(&s, "mapFrame");
                s.run("layout.update", &json!({"element": frame, "extentNumbers": true})).unwrap();
            }
            "layout-extent-fill" if wanted => {
                let frame = element(&s, "mapFrame");
                s.run("layout.addFrame", &json!({"shape": "rectangle", "x": 10, "y": 10, "w": 40, "h": 30})).unwrap();
                let other = s.project.layouts[0]
                    .elements
                    .iter()
                    .filter(|e| e.kind.code() == "mapFrame")
                    .map(|e| e.id)
                    .find(|id| *id != frame)
                    .unwrap();
                s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": frame, "of": other, "fill": "#FF000040"})).unwrap();
            }
            "layout-legend-patch-size" if wanted => {
                s.run("layout.new", &json!({"template": "map"})).unwrap();
                let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id;
                s.run("layout.update", &json!({"element": legend, "patchWidth": 20})).unwrap();
            }
            "layout-legend-patch-shape" if wanted => {
                s.run("layout.addElement", &json!({"kind": "legend", "patchShape": "circle"})).unwrap();
            }
            "layout-legend-line-patch" if wanted => {
                s.run("layout.addElement", &json!({"kind": "legend", "linePatch": "straight"})).unwrap();
            }
            "layout-legend-scaling" if wanted => {
                s.run("layout.addElement", &json!({"kind": "legend", "rowGap": 2})).unwrap();
            }
            "layout-legend-wrap" if wanted => {
                s.run("layout.addElement", &json!({"kind": "legend", "wrapWidth": 30})).unwrap();
            }
            "layout-legend-font" if wanted => {
                s.run("layout.addElement", &json!({"kind": "legend", "font": "serif"})).unwrap();
            }
            "layout-legend-level-style" if wanted => {
                s.run("layout.addElement", &json!({"kind": "legend", "labelBold": true})).unwrap();
            }
            "layout-legend-level-size" if wanted => {
                s.run("layout.addElement", &json!({"kind": "legend", "labelSizeFactor": 2})).unwrap();
            }
            "layout-north-arrow-font" if wanted => {
                s.run("layout.addElement", &json!({"kind": "northArrow", "font": "serif"})).unwrap();
            }
            "layout-scale-bar-font" if wanted => {
                s.run("layout.addElement", &json!({"kind": "scaleBar", "font": "serif"})).unwrap();
            }
            "layout-scale-bar-halo" if wanted => {
                s.run("layout.addElement", &json!({"kind": "scaleBar", "halo": true})).unwrap();
            }
            "layout-north-arrow-halo" if wanted => {
                s.run("layout.addElement", &json!({"kind": "northArrow", "halo": true})).unwrap();
            }
            "layout-north-arrow-svg" if wanted => {
                let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10"/></svg>"#;
                s.run("layout.addElement", &json!({"kind": "northArrow", "svg": svg})).unwrap();
            }
            "layout-text-halo" if wanted => {
                s.run("layout.addElement", &json!({"kind": "text", "halo": true})).unwrap();
            }
            "layout-text-outline" if wanted => {
                s.run("layout.addElement", &json!({"kind": "text", "outline": {}})).unwrap();
            }
            "layout-text-hatch" if wanted => {
                s.run("layout.addElement", &json!({"kind": "text", "fill": {"hatch": {}}})).unwrap();
            }
            "layout-legend-halo" if wanted => {
                s.run("layout.addElement", &json!({"kind": "legend", "halo": true})).unwrap();
            }
            "layout-element-rotation" if wanted => {
                s.run("layout.addElement", &json!({"kind": "rectangle", "rotation": 30})).unwrap();
            }
            "layout-grid-halo" if wanted => {
                s.run("layout.addElement", &json!({"kind": "grid", "halo": false})).unwrap();
            }
            "layout-grid-labels-outside" if wanted => {
                s.run("layout.addElement", &json!({"kind": "grid", "labelPosition": "outside"})).unwrap();
            }
            "layout-multi-grid" if wanted => {
                s.run("layout.addElement", &json!({"kind": "grid", "index": 0})).unwrap();
                s.run("layout.addElement", &json!({"kind": "grid", "index": 1, "step": 5})).unwrap();
            }
            "layout-grid-step-y" if wanted => {
                s.run("layout.addElement", &json!({"kind": "grid", "step": 10, "stepY": 5})).unwrap();
            }
            "label-obstacles" if wanted => {
                let points = rustgis_data::Dataset::new("pts", rustgis_data::GeometryType::Point, Vec::new());
                let id = s.map_mut().add_dataset(points);
                s.run("labels.placement", &json!({"layer": id, "obstacleWeight": 6})).unwrap();
            }
            _ => {}
        }
        s.project
    }

    /// What a step that opens an inline project requires is asked without reading anything that
    /// project names, as saved, without its header, from a script and from a step of a step (#3530).
    #[test]
    fn asking_what_an_inline_project_needs_reads_nothing_it_names() {
        let checks = [
            "label-obstacles",
            "shaded-relief-generalize",
            "shaded-relief-texture",
            "shaded-relief-rock-hachures",
            "raster-color-stops",
            "raster-tone-curve",
            "raster-class-style",
            "shaded-relief-adapt",
            "shaded-relief-z-scaling",
            "shaded-relief-tones",
            "layout-legend-patch-size",
            "layout-legend-patch-shape",
            "layout-legend-line-patch",
            "layout-legend-scaling",
            "layout-legend-wrap",
            "layout-legend-font",
            "layout-legend-level-style",
            "layout-legend-level-size",
            "layout-extent-numbers",
            "layout-extent-fill",
            "layout-north-arrow-font",
            "layout-scale-bar-font",
            "layout-scale-bar-halo",
            "layout-north-arrow-halo",
            "layout-north-arrow-svg",
            "layout-text-halo",
            "layout-text-outline",
            "layout-text-hatch",
            "layout-legend-halo",
            "layout-element-rotation",
            "layout-grid-halo",
            "layout-grid-labels-outside",
            "layout-grid-step-y",
            "layout-multi-grid",
        ];
        let mut listeners = Vec::new();
        for capability in checks {
            for wanted in [true, false] {
                let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                listener.set_nonblocking(true).unwrap();
                let scene = format!("http://{}/{capability}-{wanted}/scene.tif", listener.local_addr().unwrap());
                let project = inline_project_with(capability, wanted, &scene);
                let saved = project.clone().saved_text(None).unwrap().0;
                let mut headerless: Value = serde_json::from_str(&saved).unwrap();
                headerless.as_object_mut().unwrap().remove("requires");
                let mut outer = serde_json::to_value(Project::default()).unwrap();
                outer["tasks"] =
                    json!([{"name": "Open", "steps": [{"title": "Open", "command": "project.openText", "params": {"text": saved}}]}]);
                crate::render::rustgis_tiles::cache::allow_named(&scene);
                crate::Session::new(project).wait_in_place_reads().unwrap();
                while listener.accept().is_ok() {}
                for text in [saved.clone(), headerless.to_string(), outer.to_string()] {
                    assert_eq!(requires(capability, "project.openText", json!({"text": text})), wanted, "{capability}");
                    assert_eq!(requires(capability, "project.fromTemplate", json!({"text": text})), wanted, "{capability} in a template");
                    let script = format!("project.openText {}", json!({"text": text}));
                    assert_eq!(requires(capability, "script.run", json!({"script": script})), wanted, "{capability} in a script");
                }
                assert!(!requires(capability, "project.openText", json!({"text": "{\"maps\": \"font generalize extent_numbers\""})));
                listeners.push((capability, wanted, listener));
            }
        }
        for _ in 0..20 {
            for (capability, wanted, listener) in &listeners {
                let nothing = listener.accept().err().map(|e| e.kind());
                assert_eq!(nothing, Some(std::io::ErrorKind::WouldBlock), "{capability} {wanted}: the raster was read");
            }
            std::thread::sleep(std::time::Duration::from_millis(50)); // test-wait: a read that must not happen signals nothing, so a stray one gets time to arrive
        }
    }

    /// An inline project is asked as written, so what loading it would cut still counts: a layout
    /// past the most a project keeps (#3530).
    #[test]
    fn an_inline_project_requires_what_loading_it_would_cut() {
        let project = inline_project_with("layout-north-arrow-font", true, "scene.tif");
        let mut text: Value = serde_json::from_str(&project.clone().saved_text(None).unwrap().0).unwrap();
        let with_font = text["layouts"][0].clone();
        let mut plain = with_font.clone();
        plain["elements"] = json!([]);
        let mut layouts = vec![plain; crate::project::MAX_LAYOUTS];
        layouts.push(with_font);
        text["layouts"] = Value::Array(layouts);
        assert_eq!(Project::from_json(&text.to_string()).unwrap().layouts.len(), crate::project::MAX_LAYOUTS, "loading cuts it");
        assert!(requires("layout-north-arrow-font", "project.openText", json!({"text": text.to_string()})));
    }

    /// A coordinate system saved with its WKT requires `crs-wkt` only when its PROJ definition,
    /// which an older release reads, doesn't place points as the WKT does: one in grads (NTF
    /// (Paris), EPSG:4807 as GDAL writes it) does; the fixture's, whose definition does, doesn't,
    /// so an older release still opens it.
    #[test]
    fn a_system_only_its_wkt_places_requires_crs_wkt() {
        let mut p = Project::from_json(include_str!("../../../schema/fixtures/crs_with_wkt.rgis")).unwrap();
        assert!(!p.required_capabilities().contains(&"crs-wkt"));
        let grads = r#"GEOGCS["NTF (Paris)",DATUM["Nouvelle_Triangulation_Francaise_Paris",SPHEROID["Clarke 1880 (IGN)",6378249.2,293.466021293627,AUTHORITY["EPSG","7011"]],AUTHORITY["EPSG","6807"]],PRIMEM["Paris",2.33722917,AUTHORITY["EPSG","8903"]],UNIT["grad",0.0157079632679489,AUTHORITY["EPSG","9105"]]]"#;
        p.tables[0].crs = Some(rustgis_data::raster::wkt::crs_from_wkt(grads).unwrap());
        let saved = serde_json::to_value(&p).unwrap();
        assert_eq!(saved["requires"], json!(["crs-wkt"]));
        // Saved again, the same: finding out serializes the payload, not the project with its
        // header, so it doesn't ask again.
        assert_eq!(serde_json::to_value(&p).unwrap(), saved);
        // Read back, the same.
        let again = Project::from_json(&saved.to_string()).unwrap();
        assert_eq!(serde_json::to_value(&again).unwrap()["requires"], json!(["crs-wkt"]));
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/crs_wkt_required.rgis")).unwrap();
        assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["crs-wkt"]));
    }

    fn json_bytes(bytes: &[u8]) -> Value {
        serde_json::from_slice(bytes).unwrap()
    }

    /// A local style needs a capable reader; a web style remains readable by older versions.
    #[test]
    fn local_style_fixture_requires_a_reader_that_keeps_its_layer() {
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/tile_style_file.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["tile-style-file"]));
        let reopened = Project::from_json(&saved.to_string()).unwrap();
        assert_eq!(reopened.maps[0].tiles[0].url, "/data/maps/style.json");
        let mut plain = fixture;
        plain.maps[0].tiles[0].url = "https://example.test/style.json".into();
        assert!(serde_json::to_value(&plain).unwrap().get("requires").is_none());
        assert!(command_adds_style_file("map.addTiles", &json!({"url": "/data/maps/style.json"})));
        assert!(!command_adds_style_file("map.addTiles", &json!({"url": "/data/maps/archive.pmtiles"})));
        for kind in ["Style", "maplibre"] {
            assert!(command_adds_style_file("map.addTiles", &json!({"url": " /data/maps/style.json ", "kind": kind})));
        }
        let mut relative = saved;
        relative["maps"][0]["tiles"][0]["url"] = json!("styles/topo.json");
        let opened = Project::from_json(&relative.to_string()).unwrap();
        assert_eq!(opened.maps[0].tiles.len(), 1);
        assert!(opened.maps[0].tiles[0].error.as_ref().is_some_and(|e| e.contains("folder")));
        assert_eq!(serde_json::to_value(&opened).unwrap()["maps"][0]["tiles"][0]["url"], "styles/topo.json");
    }

    /// The outer saved task protects headerless inline documents, including base64 imports and
    /// a project whose own task opens another project. Web-only styles need no new capability.
    #[test]
    fn saved_inline_local_styles_require_a_reader_that_keeps_them() {
        use base64::Engine;
        let mut local: Value = serde_json::from_str(include_str!("../../../schema/fixtures/tile_style_file.rgis")).unwrap();
        local.as_object_mut().unwrap().remove("requires");
        let mut web = local.clone();
        web["maps"][0]["tiles"][0]["url"] = json!("https://example.test/style.json");
        let needs = |id: &str, params: Value| {
            let mut outer = serde_json::to_value(Project::default()).unwrap();
            outer["tasks"] = json!([{"name":"Open", "steps":[{"title":"Open", "command":id, "params":params}]}]);
            let project = Project::from_json(&outer.to_string()).unwrap();
            serde_json::to_value(project).unwrap().get("requires").cloned().unwrap_or(json!([]))
        };
        for (id, local, web) in [
            ("project.openText", local.to_string(), web.to_string()),
            ("map.import", local["maps"][0].to_string(), web["maps"][0].to_string()),
            ("map.import", local.to_string(), web.to_string()),
            ("project.fromTemplate", local.to_string(), web.to_string()),
        ] {
            assert_eq!(needs(id, json!({"text":local})), json!(["tile-style-file"]), "{id}");
            assert_eq!(needs(id, json!({"text":web})), json!([]), "{id}");
            let (local_data, web_data) =
                (base64::engine::general_purpose::STANDARD.encode(&local), base64::engine::general_purpose::STANDARD.encode(&web));
            let text_wins = id == "project.openText";
            assert_eq!(needs(id, json!({"text":local,"data":web_data})), if text_wins { json!(["tile-style-file"]) } else { json!([]) });
            assert_eq!(needs(id, json!({"text":web,"data":local_data})), if text_wins { json!([]) } else { json!(["tile-style-file"]) });
        }
        let mut nested = web;
        nested["tasks"] =
            json!([{"name":"Inner", "steps":[{"title":"Open", "command":"project.openText", "params":{"text":local.to_string()}}]}]);
        assert_eq!(needs("project.openText", json!({"text":nested.to_string()})), json!(["tile-style-file"]));
        // The shared file walk checks the whole project before map import selects its maps.
        assert_eq!(needs("map.import", json!({"text":nested.to_string()})), json!(["tile-style-file"]));
        assert_eq!(
            needs("script.run", json!({"script":format!("project.openText {}", json!({"text":local.to_string()}))})),
            json!(["tile-style-file"])
        );
    }

    /// A tile layer drawn nearest (#2804) reads back as it was and saving names `tile-resampling`;
    /// one drawn blended, as an older reader would, names nothing. So does a saved step setting it.
    #[test]
    fn tile_resampling_fixture_reads_its_setting() {
        use rustgis_map::raster::Resampling;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/tile_resampling.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["tile-resampling"]));
        assert_eq!(fixture.maps[0].tiles[0].resampling, Resampling::Nearest);
        let reopened = Project::from_json(&saved.to_string()).unwrap();
        assert_eq!(serde_json::to_value(&reopened).unwrap(), saved);
        let mut plain = fixture;
        plain.maps[0].tiles[0].resampling = Resampling::Bilinear;
        assert!(serde_json::to_value(&plain).unwrap().get("requires").is_none());
        assert!(command_resamples_tiles("map.setTiles", &json!({"index": 0, "resampling": "nearest"})));
        assert!(!command_resamples_tiles("map.setTiles", &json!({"index": 0, "resampling": "bilinear"})));
    }

    #[test]
    fn a_saved_composite_step_needs_the_command() {
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/earth_engine_composite.rgis")).unwrap();
        assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["earth-engine-composite"]));
    }

    /// What Earth Engine layers show (#5550), a stored image's and a computed one's, reads back as
    /// it was and saving names `earth-engine-source`; layers without it name nothing.
    #[test]
    fn earth_engine_source_fixture_reads_what_its_layers_show() {
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/earth_engine_source.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["earth-engine-source"]));
        let shows = |i: usize| fixture.maps[0].tiles[i].earth_engine.clone().unwrap();
        assert!(shows(0).expression.as_ref().unwrap().contains("USGS/SRTMGL1_003"));
        assert_eq!((shows(0).min, shows(0).max, shows(0).palette.len()), (Some(0.0), Some(1.0), 2));
        assert_eq!((shows(1).asset.as_deref(), shows(1).bands.len()), (Some("USGS/SRTMGL1_003"), 1));
        let reopened = Project::from_json(&saved.to_string()).unwrap();
        assert_eq!(serde_json::to_value(&reopened).unwrap(), saved);
        let mut plain = fixture;
        for t in &mut plain.maps[0].tiles {
            t.earth_engine = None;
        }
        assert!(serde_json::to_value(&plain).unwrap().get("requires").is_none());
    }

    /// A tile layer masked by a polygon layer (#2530) reads back with its mask and saving names
    /// `tile-mask`; one unmasked, as an older reader would save it, names nothing.
    #[test]
    fn tile_mask_fixture_reads_its_mask() {
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/tile_mask.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["tile-mask"]));
        assert_eq!(fixture.maps[0].tiles[0].mask.as_deref(), Some("Study area"));
        let reopened = Project::from_json(&saved.to_string()).unwrap();
        assert_eq!(serde_json::to_value(&reopened).unwrap(), saved);
        let mut plain = fixture;
        plain.maps[0].tiles[0].mask = None;
        let plain = serde_json::to_value(&plain).unwrap();
        assert!(plain.get("requires").is_none());
        assert!(plain["maps"][0]["tiles"][0].get("mask").is_none(), "no mask, no key");
    }

    /// A data cube with a public date beside one a login is for (#5922) reads back saying which it
    /// is, and saving names `tile-public-dates`; one without names nothing. A date the layer has no
    /// file for isn't kept.
    #[test]
    fn tile_public_dates_fixture_reads_its_dates() {
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/tile_public_dates.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["tile-public-dates"]));
        assert_eq!(map_file_requires(&fixture.maps[0]), ["tile-public-dates"]);
        let tile = &fixture.maps[0].tiles[0];
        let read: Vec<_> = tile.time_urls.iter().map(|(_, u)| tile.reads_anonymously(u)).collect();
        assert!(!tile.anonymous && read == [true, false], "{read:?}");
        assert_eq!(tile.login_url(), tile.time_urls[1].1);
        let reopened = Project::from_json(&saved.to_string()).unwrap();
        assert_eq!(serde_json::to_value(&reopened).unwrap(), saved);
        // What a file may hold comes to one form, which names nothing where no date differs.
        let [a, b] = [tile.time_urls[0].0, tile.time_urls[1].0];
        let settled = |public: Vec<f64>, same_file: bool| {
            let mut p = fixture.clone();
            let t = &mut p.maps[0].tiles[0];
            t.time_public = public;
            if same_file {
                t.time_urls[1].1 = t.time_urls[0].1.clone();
            }
            t.repair().unwrap();
            (t.anonymous, t.time_public.clone(), serde_json::to_value(&p).unwrap().get("requires").is_some())
        };
        assert_eq!(settled(vec![a, 5.0, f64::NAN, a], false), (false, vec![a], true));
        let mut zero = tile.clone();
        (zero.time_urls[0].0, zero.time_public) = (0.0, vec![-0.0]);
        zero.repair().unwrap();
        assert!(zero.reads_anonymously(&zero.time_urls[0].1), "either zero is the same date");
        assert_eq!(settled(vec![5.0], false), (false, vec![], false));
        assert_eq!(settled(vec![b, a], false), (true, vec![], false), "public throughout");
        assert_eq!(settled(vec![a], true), (false, vec![], false), "a file the other date reads with a login");
    }

    /// A data cube drawn in physical units (#3955) reads back with its look and saving names
    /// `raster-scaled`, as a map file's header does; one drawn as stored names nothing, as a
    /// project saved before opens. So does a saved step switching a tile layer to physical units.
    #[test]
    fn cog_tiles_scaled_fixture_reads_its_units() {
        use crate::render::rustgis_tiles::cog;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/cog_tiles_scaled.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["raster-scaled"]));
        let tile = &fixture.maps[0].tiles[0];
        assert!(cog::split(&tile.url).1.scaled && tile.time_urls.len() == 2 && tile.time_urls.iter().all(|(_, u)| cog::split(u).1.scaled));
        assert_eq!(map_file_requires(&fixture.maps[0]), ["raster-scaled"]);
        let reopened = Project::from_json(&saved.to_string()).unwrap();
        assert_eq!(serde_json::to_value(&reopened).unwrap(), saved);
        let mut stored = fixture.clone();
        stored.maps[0].tiles[0].url = stored.maps[0].tiles[0].url.replace("&scaled=1", "");
        assert_eq!(serde_json::to_value(&stored).unwrap()["requires"], json!(["raster-scaled"]), "a date in physical units");
        stored.maps[0].tiles[0].time_urls.iter_mut().for_each(|(_, u)| *u = u.replace("&scaled=1", ""));
        assert!(serde_json::to_value(&stored).unwrap().get("requires").is_none());
        assert!(command_scales_tiles("map.addTiles", &json!({"url": fixture.maps[0].tiles[0].url, "kind": "cog"})));
        assert!(!command_scales_tiles("map.addTiles", &json!({"url": "https://x.org/e.tif#dequantize=aef&scaled=1", "kind": "cog"})));
        assert!(command_scales_tiles("layer.addUrl", &json!({"url": "https://x.org/b.tif", "cube": true, "scaled": true})));
        assert!(command_scales_tiles("layer.addUrl", &json!({"url": "https://x.org/b_{date:YYYY}.tif", "scaled": "yes"})));
        assert!(command_scales_tiles("layer.addUrl", &json!({"url": "https://x.org/b.tif#cube=1&scaled=1"})));
        assert!(
            command_scales_tiles("layer.addUrl", &json!({"url": "https://x.org/b.tif#cube=1", "scaled": true})),
            "a cube by its address"
        );
        let aef = json!({"url": "https://x.org/e.tif#dequantize=aef&cube=1", "scaled": true});
        assert!(!command_scales_tiles("layer.addUrl", &aef), "embeddings stay stored");
        assert!(!command_scales_tiles("layer.addUrl", &json!({"url": "https://x.org/b.tif", "scaled": true})), "a raster");
        assert!(!command_scales_tiles("layer.addUrl", &json!({"url": "https://x.org/b.tif", "cube": true, "scaled": false})));
        assert!(command_scales_tiles("map.setTiles", &json!({"index": 0, "scaled": true})));
        assert!(command_scales_tiles("map.setTiles", &json!({"index": 0, "scaled": "true"})));
        assert!(!command_scales_tiles("map.setTiles", &json!({"index": 0, "scaled": false})));
        assert!(!command_scales_tiles("map.setTiles", &json!({"index": 0, "scaled": null})));
    }

    /// Snapping targets saved other than as they start (#4876) are required by name, so an older
    /// reader that would save them away refuses the project; a project with them as they start,
    /// and one with only the older switches, tolerance or on/off changed, requires nothing.
    #[test]
    fn snapping_modes_are_required_only_when_changed() {
        let saved = |change: &dyn Fn(&mut rustgis_map::design::Snapping)| {
            let mut project = Project::default();
            change(&mut project.maps[0].editing.snapping);
            serde_json::to_value(&project).unwrap()
        };
        assert!(saved(&|_| {}).get("requires").is_none());
        let older = saved(&|s| {
            s.enabled = true;
            s.tolerance_px = 25.0;
            (s.vertex, s.edge, s.end) = (false, false, false);
        });
        assert!(older.get("requires").is_none(), "{older}");
        let changes: [&dyn Fn(&mut rustgis_map::design::Snapping); 5] =
            [&|s| s.midpoint = false, &|s| s.intersection = false, &|s| s.center = false, &|s| s.quadrant = false, &|s| {
                s.geometric_center = true
            }];
        for change in changes {
            assert_eq!(saved(&change)["requires"], json!(["snapping-modes"]));
        }
    }

    /// A saved MGRS graticule drawn on top in a color of its own (#1042 piece 8) reads back as it
    /// was, and saving names all three again; a map without them names none.
    #[test]
    fn graticule_mgrs_fixture_reads_its_grid() {
        use rustgis_map::graticule::GraticuleType;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/graticule_mgrs.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["graticule-mgrs", "graticule-on-top", "graticule-color"]));
        let map = &fixture.maps[0];
        assert_eq!(map.graticule_type, GraticuleType::Mgrs);
        assert!(map.graticule && map.graticule_on_top);
        assert_eq!(map.graticule_color.map(|c| (c.r(), c.g(), c.b(), c.a())), Some((48, 48, 48, 153)));
        let reopened = Project::from_json(&saved.to_string()).unwrap();
        assert_eq!(serde_json::to_value(&reopened).unwrap(), saved);
        let mut plain = fixture;
        let map = &mut plain.maps[0];
        map.graticule_type = GraticuleType::Utm;
        map.graticule_on_top = false;
        map.graticule_color = None;
        assert!(serde_json::to_value(&plain).unwrap().get("requires").is_none());
    }

    /// A block diagram's walls layer reads back as it was and saving names it in `requires`; a
    /// block without one doesn't (#2173).
    #[test]
    fn terrain_block_walls_layer_fixture_requires_it() {
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/terrain_block_walls_layer_v2.rgis")).unwrap();
        let block = fixture.maps[0].view.terrain.as_ref().and_then(|t| t.block.as_ref());
        assert_eq!(block.and_then(|b| b.walls_layer.as_deref()), Some("geologia"));
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["terrain-block", "terrain-block-walls-layer"]));
        let mut plain = fixture;
        if let Some(b) = plain.maps[0].view.terrain.as_mut().and_then(|t| t.block.as_mut()) {
            b.walls_layer = None;
        }
        assert_eq!(serde_json::to_value(&plain).unwrap()["requires"], json!(["terrain-block"]));
    }

    /// A band along the top of a block's walls (#2607) reads back as it was, and saving names it in
    /// `requires`; the same block without it doesn't.
    #[test]
    fn terrain_block_walls_top_fixture_requires_it() {
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/terrain_block_walls_top_v2.rgis")).unwrap();
        let top = fixture.maps[0].view.terrain.as_ref().and_then(|t| t.block.as_ref()).and_then(|b| b.walls_top.clone());
        assert_eq!(
            top,
            Some(rustgis_map::view::WallsTop { layer: "solos".into(), thickness: rustgis_map::view::BandThickness::Metres(150.0) })
        );
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["terrain-block", "terrain-block-walls-layer", "terrain-block-walls-top"]));
        assert_eq!(saved["maps"][0]["view"]["terrain"]["block"]["walls_top"], json!({"layer": "solos", "thickness": 150.0}));
        let mut plain = fixture;
        if let Some(b) = plain.maps[0].view.terrain.as_mut().and_then(|t| t.block.as_mut()) {
            b.walls_top = None;
        }
        assert_eq!(serde_json::to_value(&plain).unwrap()["requires"], json!(["terrain-block", "terrain-block-walls-layer"]));
    }

    /// A block's water floor read from a bed raster (#2434) reads back by the raster's name, and
    /// saving names it in `requires`; the same water without a bed doesn't.
    #[test]
    fn terrain_block_water_bed_fixture_requires_it() {
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/terrain_block_water_bed_v2.rgis")).unwrap();
        let water = fixture.maps[0].view.terrain.as_ref().and_then(|t| t.block.as_ref()).and_then(|b| b.water.clone());
        assert_eq!(water, Some(rustgis_map::view::BlockWater { depth: Some(8.0), field: None, bed: Some("batimetria".into()) }));
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["terrain-block", "terrain-water", "terrain-block-water", "terrain-block-water-bed"]));
        assert_eq!(saved["maps"][0]["view"]["terrain"]["block"]["water"], json!({"depth": 8.0, "bed": "batimetria"}));
        let mut plain = fixture;
        if let Some(w) = plain.maps[0].view.terrain.as_mut().and_then(|t| t.block.as_mut()).and_then(|b| b.water.as_mut()) {
            w.bed = None;
        }
        assert_eq!(serde_json::to_value(&plain).unwrap()["requires"], json!(["terrain-block", "terrain-water", "terrain-block-water"]));
    }

    /// A saved image marker reads back as the image it was, and saving names it again.
    #[test]
    fn picture_markers_fixture_reads_its_image() {
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/picture_markers.rgis")).unwrap();
        let rustgis_map::Renderer::Single(symbol) = &fixture.styles[0].renderer else { panic!("a single symbol") };
        let rustgis_map::Marker::Picture(picture) = symbol.marker else { panic!("an image marker") };
        assert!(picture.base64().starts_with("iVBORw0KGgo") && !picture.is_dropped());
        assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["picture-markers"]));
    }

    #[test]
    fn model_layer_lists_preserve_literal_names() {
        let project = Project::from_json(include_str!("../../../schema/fixtures/model_layer_lists.rgis")).unwrap();
        let steps = &project.models[0].steps;
        assert_eq!(steps[0].params["inputs"], json!(["First;Second", "Third"]));
        assert_eq!(serde_json::to_value(&project).unwrap()["requires"], json!(["model-layer-lists"]));
        let mut graph = crate::model::checked_steps_to_graph(steps).unwrap();
        assert_eq!(graph.edges.len(), 2);
        assert_eq!(model_capabilities(&[], Some(&graph)), ["model-layer-lists"]);
        assert!(requires("model-layer-lists", "model.run", json!({"graph":graph})));
        for input in &mut graph.nodes {
            if input.layer.as_deref() == Some("First;Second") {
                input.layer = Some("First".into());
            }
        }
        assert!(model_capabilities(&[], Some(&graph)).is_empty());
        assert!(!requires("model-layer-lists", "merge", json!({"inputs":"First;Third"})));
    }

    #[test]
    fn list_capability_follows_tool_outputs_and_inline_node_ids() {
        let steps = [
            ModelStep { tool: "buffer".into(), params: json!({"input":"First;Second","distance":10}) },
            ModelStep { tool: "merge".into(), params: json!({"inputs":"%1"}) },
        ];
        let graph = crate::model::checked_steps_to_graph(&steps).unwrap();
        assert_eq!(model_capabilities(&steps, None), ["model-layer-lists"]);
        assert_eq!(model_capabilities(&[], Some(&graph)), ["model-layer-lists"]);
        assert_eq!(crate::model::graph_to_steps(&graph)[1].params["inputs"], json!(["%1"]));
        assert!(requires("model-layer-lists", "model.new", json!({"steps":steps})));
        assert!(requires("model-layer-lists", "model.run", json!({"graph":graph})));
        assert!(model_capabilities(&steps[..1], None).is_empty());

        for (source, target) in [("i", "m"), (" i ", " m ")] {
            let inline = json!({
                "nodes":[{"id":" i ","kind":"input","layer":"First;Second"},{"id":" m ","kind":"tool","tool":"merge"}],
                "edges":[{"from":source,"fromPort":"out","to":target,"toPort":"inputs"}]
            });
            let normalized = crate::model::graph_from_json(&inline).unwrap();
            assert_eq!(normalized.edges.len(), 1);
            assert_eq!(model_capabilities(&[], Some(&normalized)), ["model-layer-lists"]);
            assert!(requires("model-layer-lists", "model.run", json!({"graph":inline})));
        }

        // A discarded malformed node with the same ID must not hide a retained list destination.
        let duplicate_id = json!({
            "nodes": [
                {"id": "i", "kind": "input", "layer": "First;Second"},
                {"id": "m", "kind": "tool", "tool": "buffer", "x": "bad"},
                {"id": "m", "kind": "tool", "tool": "merge"}
            ],
            "edges": [{"from": "i", "fromPort": "out", "to": "m", "toPort": "inputs"}]
        });
        assert!(requires("model-layer-lists", "model.run", json!({"graph": duplicate_id})));

        // A padded reference stays literal even on a single-layer port.
        for (key, value, expected) in [("input", " %1 ", true), ("input", "%1", false), ("output", " %1 ", false)] {
            let step = [ModelStep { tool: "buffer".into(), params: json!({(key): value}) }];
            assert_eq!(model_capabilities(&step, None).contains(&"model-layer-lists"), expected);
            assert_eq!(requires("model-layer-lists", "model.new", json!({"steps":step})), expected);
        }
        for literal in ["%1;Countries", " %1 "] {
            let step = [ModelStep { tool: "merge".into(), params: json!({"inputs": literal}) }];
            assert_eq!(model_capabilities(&step, None), ["model-layer-lists"], "{literal}");
            assert!(requires("model-layer-lists", "model.new", json!({"steps": step})), "{literal}");
        }
    }

    /// A saved mosaic that settles its overlaps otherwise than by the first input (#2595) keeps
    /// asking for that once read and saved again.
    #[test]
    fn a_mosaic_operator_is_required_by_the_task_that_sets_it() {
        let project = Project::from_json(include_str!("../../../schema/fixtures/raster_mosaic_operator.rgis")).unwrap();
        assert_eq!(project.tasks[0].steps[0].params["operator"], "mean");
        assert_eq!(serde_json::to_value(project).unwrap()["requires"], json!(["raster-mosaic-operator"]));
        for (operator, needed) in [(json!("last"), true), (json!("first"), false), (json!(null), false)] {
            let script = json!({"script": format!("raster.mosaic {}", json!({"inputs": ["a", "b"], "operator": operator}))});
            assert_eq!(command_settles_overlaps("script.run", &script), needed, "{script}");
        }
    }

    #[test]
    fn raster_pmtiles_format_is_required_only_beyond_png() {
        let project = Project::from_json(include_str!("../../../schema/fixtures/raster_pmtiles_format.rgis")).unwrap();
        assert_eq!(project.models[0].steps[0].params["format"], "WebP");
        assert_eq!(serde_json::to_value(project).unwrap()["requires"], json!(["raster-pmtiles-format"]));
        for (format, needs) in [(json!(null), false), (json!(""), false), (json!(" png "), false), (json!(" webp "), true)] {
            let run = json!({"tool":"Raster to PMTiles","params":{"format":format}});
            assert_eq!(command_uses_raster_pmtiles_format("gp.run", &run), needs);
            assert_eq!(command_uses_raster_pmtiles_format("gp.batch", &run), needs);
            assert_eq!(command_uses_raster_pmtiles_format("script.run", &json!({"script":format!("gp.run {run}")})), needs);
        }
        assert!(!command_uses_raster_pmtiles_format("vectorToPmtiles", &json!({"format":"WebP"})));
    }

    /// A grid system other than A5 on A5's tools requires `dggs-system` wherever a run is saved;
    /// A5, blank or none needs nothing, as such a run means the same to an older reader.
    #[test]
    fn a_grid_system_other_than_a5_is_required() {
        for (params, needed) in [
            (json!({"resolution": 5}), false),
            (json!({"system": "A5"}), false),
            (json!({"system": " a5 "}), false),
            (json!({"system": ""}), false),
            (json!({"system": null}), false),
            (json!({"system": "H3"}), true),
            (json!({"system": "Hexagon"}), true),
            (json!({"system": 5}), true),
        ] {
            for tool in ["a5Grid", "a5Aggregate"] {
                assert_eq!(command_uses_dggs_system(tool, &params), needed, "{tool} {params}");
                let run = json!({"tool": tool, "params": params});
                assert_eq!(command_uses_dggs_system("gp.run", &run), needed, "gp.run {params}");
                assert_eq!(command_uses_dggs_system("gp.batch", &run), needed, "gp.batch {params}");
                let script = json!({"script": format!("gp.run {run}")});
                assert_eq!(command_uses_dggs_system("script.run", &script), needed, "script {params}");
                let steps = vec![ModelStep { tool: tool.into(), params: params.clone() }];
                assert_eq!(model_capabilities(&steps, None).contains(&"dggs-system"), needed, "model {params}");
            }
            assert!(!command_uses_dggs_system("buffer", &params));
        }
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/dggs_system.rgis")).unwrap();
        assert_eq!(fixture.models[0].steps[0].params["system"], "H3");
        assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["dggs-system"]));
    }

    /// A saved command that sets an SVG as a marker's image requires `svg-markers` as well as
    /// `picture-markers`, in every replayable container: a reader of PNG and JPEG markers only
    /// would refuse the command when it replays. A PNG requires `picture-markers` alone, and an
    /// image that is neither is refused by the command anyway (#2266 part E1b).
    #[test]
    fn a_saved_command_setting_an_svg_marker_requires_svg_markers() {
        use base64::Engine;
        let svg = base64::engine::general_purpose::STANDARD.encode(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 4"/>"#);
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYGD4DwABBAEAwS2OUAAAAABJRU5ErkJggg==";
        let base = serde_json::to_value(Project::default()).unwrap();
        for (image, expected) in [(png.to_string(), vec!["picture-markers"]), (svg, vec!["picture-markers", "svg-markers"])] {
            for (command, params) in [
                ("layer.marker", json!({"layer": "Cities", "image": image})),
                ("layer.lineStrokes", json!({"layer": "Rivers", "strokes": [{"width": 1}, {"markers": {"image": image}}]})),
                ("layer.fillLayers", json!({"layer": "Lakes", "fills": [{"pattern": "dots", "image": image}]})),
            ] {
                let script = format!("# Icons\n{command} {params}");
                for (field, value) in [
                    ("tasks", json!([{"name": "Task", "steps": [{"title": "Icon", "command": command, "params": params}]}])),
                    (
                        "tasks",
                        json!([{"name": "Script", "steps": [{"title": "Icon", "command": "script.run", "params": {"script": script}}]}]),
                    ),
                    ("notebooks", json!([{"name": "Notebook", "cells": [{"kind": "code", "source": script}]}])),
                    (
                        "gp_history",
                        json!([{"tool": "Marker", "params": {}, "command": [command, params], "ok": true, "messages": [], "millis": 0}]),
                    ),
                ] {
                    let mut document = base.clone();
                    document[field] = value;
                    let project = Project::from_json(&document.to_string()).unwrap();
                    assert_eq!(serde_json::to_value(&project).unwrap()["requires"], json!(expected), "{field} {command} {image}");
                }
            }
        }
    }

    /// The steps a saved `task.new` or `task.addStep` creates require what the same steps require
    /// when a task holds them, wherever the command is saved (#3657). As a task's own step the
    /// command never runs, so there it requires nothing.
    #[test]
    fn task_steps_a_saved_command_creates_require_what_they_use() {
        let fixture =
            Project::from_json(include_str!("../../../schema/fixtures/layout_extent_indicators.rgis")).unwrap().saved_text(None).unwrap().0;
        let weigh = |weight: u64| json!({"title": "W", "command": "labels.placement", "params": {"weight": weight}});
        let line = format!("labels.placement {}", json!({"weight": 9}));
        for (step, expected) in [
            (weigh(9), Some("label-weight")),
            (weigh(u64::from(rustgis_map::symbology::DEFAULT_LABEL_WEIGHT)), None),
            (json!({"title": "O", "command": "project.openText", "params": {"text": fixture}}), Some("layout-extent-indicators")),
            (
                json!({"title": "G", "command": "model.run", "params": graph_of_one_tool("a5Grid", json!({"system": "H3"}))}),
                Some("dggs-system"),
            ),
            (json!({"title": "S", "command": "script.run", "params": {"script": line}}), Some("label-weight")),
            (
                json!({"title": "E", "command": "share.exportTable", "params": {"path": "a.csv", "sort": "name"}}),
                Some("table-export-order"),
            ),
            // A created `model.new` with inline steps, and a created script that holds a graph or isn't text.
            (
                json!({"title": "M", "command": "model.new", "params": {"steps": [{"tool": "a5Grid", "params": {"system": "H3"}}]}}),
                Some("dggs-system"),
            ),
            (
                json!({"title": "R", "command": "script.run", "params": {"script": format!("model.run {}", graph_of_one_tool("a5Grid", json!({"system": "H3"})))}}),
                Some("dggs-system"),
            ),
            (json!({"title": "T", "command": "script.run", "params": {"script": 7}}), None),
            // A task doesn't run a task command, so what a created `task.new` would create isn't read;
            // a created `task.import` is read as a saved one is (#3476).
            (json!({"title": "N", "command": "task.new", "params": {"steps": [weigh(9)]}}), None),
            (
                json!({"title": "I", "command": "task.import", "params": {"text": json!({"name": "T", "steps": [weigh(9)]}).to_string()}}),
                Some("label-weight"),
            ),
        ] {
            for (command, params) in [("task.new", json!({"steps": [step]})), ("task.addStep", step.clone())] {
                let expected = expected.map(|name| json!([name]));
                let saved = saved_requires_of_inline(command, &params);
                assert_eq!(saved, [None, expected.clone(), expected.clone(), expected], "{command} {params}");
            }
        }
    }

    /// `task.new`'s `steps` are read as far as the command takes them; what it can't take as steps,
    /// and `task.editStep`, which changes only a step's words, require nothing.
    #[test]
    fn task_steps_are_read_as_task_new_takes_them() {
        let weigh = json!({"title": "W", "command": "labels.placement", "params": {"weight": 9}});
        let plain = json!({"title": "P", "command": "map.zoomIn"});
        let steps_with = |count: usize, at: usize| {
            let mut steps = vec![plain.clone(); count];
            steps[at] = weigh.clone();
            json!({"steps": steps})
        };
        let most = crate::cmd::items::MAX_TASK_STEPS;
        let needs = Some(json!(["label-weight"]));
        for (command, params, expected) in [
            ("task.new", steps_with(most, 0), needs.clone()),
            ("task.new", steps_with(most, most - 1), needs.clone()),
            ("task.new", steps_with(most + 1, 0), None),
            ("task.new", json!({"steps": []}), None),
            ("task.new", json!({"steps": "labels.placement"}), None),
            ("task.new", json!({"steps": [null, 7, {"params": {"weight": 9}}]}), None),
            ("task.addStep", json!({"title": "W", "params": {"weight": 9}}), None),
            ("task.editStep", json!({"step": 0, "command": "labels.placement", "params": {"weight": 9}}), None),
        ] {
            // The task's own step (container 0) never runs the command.
            let saved = saved_requires_of_inline(command, &params);
            assert_eq!(saved[1..], [expected.clone(), expected.clone(), expected], "{command} {params}");
        }
    }

    /// A script a created step runs is read, but not the steps its lines create in turn: a project
    /// that has such a line requires every capability a release knows, so an older one refuses it.
    #[test]
    fn task_steps_created_two_levels_down_require_everything() {
        let sorted = |mut names: Vec<String>| {
            names.sort_unstable();
            names
        };
        let all = sorted(crate::project::CAPABILITIES.iter().map(|name| name.to_string()).collect());
        let needs = |saved: &Option<Value>| sorted(serde_json::from_value(saved.clone().unwrap_or_else(|| json!([]))).unwrap());
        let owned = |names: Vec<&str>| sorted(names.into_iter().map(String::from).collect());
        let script_step = |script: &str| json!({"title": "S", "command": "script.run", "params": {"script": script}});
        let task_step = |step: Value| serde_json::from_value::<crate::project::TaskStep>(step).unwrap();
        let escaped = |s: &str| format!("\"{}\"", s.replace('\\', "\\u005c").replace('"', "\\u0022"));
        let nest = |levels: usize| {
            let mut script = r#"labels.placement {"weight":9}"#.to_string();
            for _ in 0..levels {
                let text = escaped(&script);
                script = format!(r#"task.new {{"steps":[{{"title":"S","command":"script.run","params":{{"script":{text}}}}}]}}"#);
            }
            script
        };
        assert_eq!(task_capabilities(&[task_step(script_step(&nest(1)))]), ["label-weight"]);
        for levels in [2, 200] {
            assert_eq!(owned(task_capabilities(&[task_step(script_step(&nest(levels)))])), all, "{levels}");
        }

        // A second creation that needs nothing itself, wherever the first one is saved.
        let second = r#"task.addStep {"title":"A","command":"map.zoomIn"}"#;
        let create = json!({"steps": [script_step(second)]});
        let saved = saved_requires_of_inline("task.new", &create);
        assert_eq!(saved[0], None, "a task's own step never runs the command");
        for saved in &saved[1..] {
            assert_eq!(needs(saved), all);
        }
        // Said once each, beside a step that needs one of them by itself.
        let export = json!({"title": "E", "command": "share.exportTable", "params": {"path": "a.csv", "sort": "name"}});
        let both = json!({"steps": [script_step(second), export]});
        for saved in &saved_requires_of_inline("task.new", &both)[1..] {
            assert_eq!(needs(saved), all);
        }
        let first = format!("task.new {create}");
        let model = serde_json::from_value::<ModelStep>(json!({"tool": "script.run", "params": {"script": first}})).unwrap();
        assert_eq!(owned(model_capabilities(&[model], None)), all);
        let file = json!({"name": "T", "steps": [script_step(&first)]}).to_string();
        assert!(requires("label-weight", "task.import", json!({"text": file})));

        // A document that a later line opens is covered too.
        let wkt = include_str!("../../../schema/fixtures/crs_wkt_required.rgis");
        let wkt = Project::from_json(wkt).unwrap().saved_text(None).unwrap().0;
        let mut document = serde_json::to_value(Project::default()).unwrap();
        document["notebooks"] = json!([{"name": "N", "cells": [
            {"kind": "code", "source": first},
            {"kind": "code", "source": format!("project.openText {}", json!({"text": wkt}))},
        ]}]);
        let project = Project::from_json(&document.to_string()).unwrap();
        assert_eq!(needs(&serde_json::to_value(&project).unwrap().get("requires").cloned()), all);
        // Everything is required already, so `requires` can't show that the walk went on to the
        // second cell: the texts it read can. The project it opened is one of them.
        let reads = OpenedReads::default();
        let _ = project.required_capabilities_at(0, &reads);
        assert!(reads.read.borrow().values().any(|texts| !texts.is_empty()), "the document a later cell opens is read");

        // A name that a project's own coordinate system also asks for is said once.
        let mut own = serde_json::from_str::<Value>(include_str!("../../../schema/fixtures/crs_wkt_required.rgis")).unwrap();
        own["notebooks"] = document["notebooks"].clone();
        let own = Project::from_json(&own.to_string()).unwrap();
        let said = serde_json::to_value(&own).unwrap()["requires"].as_array().unwrap().clone();
        assert_eq!(said.iter().filter(|name| *name == "crs-wkt").count(), 1, "{said:?}");

        // What a second-level `task.addStep` can't take as a step leaves nothing unread, as for `task.new`.
        for line in [
            "task.addStep".to_string(),
            "task.addStep {}".to_string(),
            r#"task.addStep {"title":"A"}"#.to_string(),
            r#"task.addStep {"title":"A","command":"task.new"}"#.to_string(),
        ] {
            let nest = format!("task.new {}", json!({"steps": [script_step(&line)]}));
            assert!(task_capabilities(&[task_step(script_step(&nest))]).is_empty(), "{line}");
        }
        // A second-level command that creates no step leaves nothing unread.
        let many = json!({"steps": vec![json!({"title": "P", "command": "map.zoomIn"}); crate::cmd::items::MAX_TASK_STEPS + 1]});
        for line in ["task.new {}".to_string(), r#"task.new {"steps":[]}"#.to_string(), format!("task.new {many}")] {
            assert!(
                task_capabilities(&[task_step(script_step(&format!("task.new {}", json!({"steps": [script_step(&line)]}))))]).is_empty()
            );
        }

        // A task's own step that creates one never runs, in a saved task or an imported one.
        let weigh = json!({"title": "W", "command": "labels.placement", "params": {"weight": 9}});
        let own = json!({"title": "N", "command": "task.new", "params": {"steps": [weigh]}});
        assert!(task_capabilities(&[task_step(own.clone())]).is_empty());
        let file = json!({"name": "T", "steps": [own]}).to_string();
        assert!(!requires("label-weight", "task.import", json!({"text": file})));
    }

    /// A `model.run` command given `graph` inline, as a saved task step, a script line in a task, a
    /// notebook cell and a recorded command: what a project saves as `requires` for each (`None`:
    /// no header).
    fn saved_requires_of_inline_graph(run: &Value) -> Vec<Option<Value>> {
        saved_requires_of_inline("model.run", run)
    }

    /// The cell that a saved `notebook.addCell` or `notebook.editCell` writes requires what its
    /// command lines do, wherever the command is saved (#4602): an older reader would write the
    /// cell, and its lines would run there without what they need.
    #[test]
    fn a_cell_a_saved_command_writes_requires_what_its_lines_do() {
        let weigh = |weight: u64| format!("labels.placement {}", json!({"weight": weight}));
        let plain = u64::from(rustgis_map::symbology::DEFAULT_LABEL_WEIGHT);
        let task = |step: Value| format!("task.new {}", json!({"steps": [step]}));
        let fixture =
            Project::from_json(include_str!("../../../schema/fixtures/layout_extent_indicators.rgis")).unwrap().saved_text(None).unwrap().0;
        for (command, params, expected) in [
            ("notebook.addCell", json!({"source": weigh(9)}), Some("label-weight")),
            ("notebook.addCell", json!({"kind": "code", "source": format!("# Labels\n\n{}", weigh(9))}), Some("label-weight")),
            ("notebook.addCell", json!({"kind": null, "source": weigh(9)}), Some("label-weight")),
            ("notebook.editCell", json!({"cell": 0, "source": weigh(9)}), Some("label-weight")),
            // What a line opens, exports or creates, as where the line is saved itself.
            (
                "notebook.addCell",
                json!({"source": format!("project.openText {}", json!({"text": fixture}))}),
                Some("layout-extent-indicators"),
            ),
            ("notebook.addCell", json!({"source": r#"share.exportTable {"path":"a.csv","sort":"name"}"#}), Some("table-export-order")),
            (
                "notebook.addCell",
                json!({"source": task(json!({"title": "W", "command": "labels.placement", "params": {"weight": 9}}))}),
                Some("label-weight"),
            ),
            // Lines that need nothing, text, a kind the command refuses, and what isn't a source.
            ("notebook.addCell", json!({"source": weigh(plain)}), None),
            ("notebook.addCell", json!({"kind": "markdown", "source": weigh(9)}), None),
            ("notebook.addCell", json!({"kind": "text", "source": weigh(9)}), None),
            ("notebook.addCell", json!({"kind": "sql", "source": weigh(9)}), None),
            ("notebook.addCell", json!({"source": 7}), None),
            ("notebook.addCell", json!({}), None),
            ("notebook.editCell", json!({"cell": 0, "source": "What the map shows"}), None),
            ("notebook.removeCell", json!({"cell": 0, "source": weigh(9)}), None),
        ] {
            let expected = expected.map(|name| json!([name]));
            for saved in saved_requires_of_inline(command, &params) {
                assert_eq!(saved, expected, "{command} {params}");
            }
            // The walk over a file of its own, such as a task's, finds the same.
            let own = serde_json::to_value(commands_capabilities([(command, &params)])).unwrap();
            assert_eq!(own, expected.unwrap_or_else(|| json!([])), "{command} {params}");
        }
        // Written by a step that a saved command creates.
        let step = json!({"title": "C", "command": "notebook.addCell", "params": {"source": weigh(9)}});
        for saved in &saved_requires_of_inline("task.new", &json!({"steps": [step]}))[1..] {
            assert_eq!(*saved, Some(json!(["label-weight"])));
        }
    }

    /// A cell whose lines write command lines in a cell again, or create steps that do, isn't
    /// followed: it requires every capability a release knows, so an older one refuses it.
    #[test]
    fn a_cell_that_writes_a_cell_requires_everything() {
        let escaped = |s: &str| format!("\"{}\"", s.replace('\\', "\\u005c").replace('"', "\\u0022"));
        let nest = |levels: usize| {
            (1..levels).fold("map.zoomIn".to_string(), |line, _| format!(r#"notebook.addCell {{"source":{}}}"#, escaped(&line)))
        };
        let everything = |command: &str, params: &Value| {
            let own = commands_capabilities([(command, params)]);
            assert!(crate::project::CAPABILITIES.iter().all(|name| own.contains(name)), "{command} {params:.80}");
            for saved in saved_requires_of_inline(command, params) {
                let saved: Vec<String> = serde_json::from_value(saved.unwrap_or_default()).unwrap_or_default();
                assert!(crate::project::CAPABILITIES.iter().all(|name| saved.iter().any(|s| s == name)), "{command} {params:.80}");
            }
        };
        assert_eq!(commands_capabilities([("notebook.addCell", &json!({"source": nest(1)}))]), Vec::<&str>::new());
        // 100 levels still fit in a cell, which holds 200,000 characters.
        for levels in [2, 3, 100] {
            everything("notebook.addCell", &json!({"source": nest(levels)}));
        }
        let script =
            |line: &str| format!("task.new {}", json!({"steps": [{"title": "S", "command": "script.run", "params": {"script": line}}]}));
        everything("notebook.addCell", &json!({"source": script(&nest(3))}));
        everything("notebook.addCell", &json!({"source": r#"notebook.addCell {"source":"map.theme.add {\"name\":\"Day\"}"}"#}));
        everything("notebook.addCell", &json!({"source": script(&script("map.zoomIn"))}));
        // A cell that a created script writes is read, so it requires no more than its lines do.
        let weigh = r#"labels.placement {"weight":9}"#;
        let cell = |line: &str| format!("notebook.addCell {}", json!({"source": line}));
        for (line, expected) in [(weigh, vec!["label-weight"]), ("map.zoomIn", vec![])] {
            for command in ["script.run", "notebook.addCell"] {
                let key = if command == "script.run" { "script" } else { "source" };
                assert_eq!(commands_capabilities([(command, &json!({key: script(&cell(line))}))]), expected, "{command} {line}");
            }
        }
        // Text written by the inner command is no command line.
        for note in [
            r#"notebook.addCell {"kind":"markdown","source":"map.zoomIn"}"#,
            r#"notebook.editCell {"cell":0,"source":"Overview"}"#,
            r#"notebook.editCell {"cell":0,"source":"The end."}"#,
            r#"notebook.addCell {"source":"x=1"}"#,
        ] {
            assert_eq!(commands_capabilities([("notebook.addCell", &json!({"source": note}))]), Vec::<&str>::new(), "{note}");
        }
    }

    #[test]
    fn a_graduated_divisor_is_required_in_layers_styles_and_saved_steps() {
        let text = include_str!("../../../schema/fixtures/graduated_normalization.rgis");
        let mut s = crate::Session::new(Project::from_json(text).unwrap());
        let layer = s.map().layer_by_name("regions").unwrap();
        assert_eq!(layer.renderer.normalization(), Some("population"));
        let c = layer.renderer.classer(&layer.dataset, None);
        let keys = (0..3).map(|i| layer.renderer.class_key(&layer.dataset, i, &c)).collect::<Vec<_>>();
        assert_eq!(keys, [Some(0), Some(1), None]);
        let expected = json!(["graduated-normalization"]);
        assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], expected);
        s.run("style.new", &json!({"layer":"regions", "name":"Rate"})).unwrap();
        for (kind, command) in [("layer", "layer.addLayerFile"), ("styles", "style.add"), ("map", "map.import")] {
            let (_, bytes) = crate::cmd::items::item_bytes(&mut s, kind, &json!({"layer":"regions"})).unwrap();
            let text = String::from_utf8(bytes).unwrap();
            assert_eq!(serde_json::from_str::<Value>(&text).unwrap()["requires"], expected, "{kind}");
            let needs = commands_capabilities([(command, &json!({"text":text}))]);
            assert!(needs.contains(&"graduated-normalization"), "{command}");
        }
        for saved in saved_requires_of_inline("layer.symbology", &json!({"type":"graduated","field":"cases","normalization":"population"}))
        {
            assert_eq!(saved.as_ref(), Some(&expected));
        }
    }

    /// A saved `select.byAttributes` given a standalone table (#4254) requires `select-table`
    /// wherever it is saved (#4602): an older reader ignores `"table"` and selects in a layer.
    #[test]
    fn selecting_in_a_standalone_table_is_required_wherever_it_is_saved() {
        for (params, expected) in [
            (json!({"table": "stats", "where": "1=1"}), Some(json!(["select-table"]))),
            (json!({"table": 1, "where": "1=1"}), Some(json!(["select-table"]))),
            (json!({"table": null, "where": "1=1"}), None),
            (json!({"layer": "stats", "where": "1=1"}), None),
            (json!({"where": "1=1"}), None),
        ] {
            for saved in saved_requires_of_inline("select.byAttributes", &params) {
                assert_eq!(saved, expected, "{params}");
            }
            let cell = json!({"source": format!("select.byAttributes {params}")});
            for saved in saved_requires_of_inline("notebook.addCell", &cell) {
                assert_eq!(saved, expected, "{cell}");
            }
            let script = json!({"script": format!("select.byAttributes {params}")});
            assert_eq!(requires("select-table", "script.run", script), expected.is_some(), "a model's script: {params}");
        }
        // The fixture opens and is saved with the same requirement.
        let project = Project::from_json(include_str!("../../../schema/fixtures/select_table.rgis")).unwrap();
        assert_eq!(project.tasks[0].steps[0].command, "select.byAttributes");
        assert_eq!(serde_json::to_value(&project).unwrap()["requires"], json!(["select-table"]));
    }

    /// A saved `edit.delete` given a standalone table (#3594) requires `delete-table-rows` wherever
    /// it is saved (#6501): 0.7 to 0.9 ignore its parameters and delete the selected features.
    #[test]
    fn deleting_rows_of_a_standalone_table_is_required_wherever_it_is_saved() {
        for (params, expected) in [
            (json!({"table": "stats", "rows": [0]}), Some(json!(["delete-table-rows"]))),
            (json!({"table": 1, "rows": [[0, 4], 9]}), Some(json!(["delete-table-rows"]))),
            (json!({"table": null}), None),
            (json!({}), None),
        ] {
            for saved in saved_requires_of_inline("edit.delete", &params) {
                assert_eq!(saved, expected, "{params}");
            }
            let cell = json!({"source": format!("edit.delete {params}")});
            for saved in saved_requires_of_inline("notebook.addCell", &cell) {
                assert_eq!(saved, expected, "{cell}");
            }
            let script = json!({"script": format!("edit.delete {params}")});
            assert_eq!(requires("delete-table-rows", "script.run", script), expected.is_some(), "a model's script: {params}");
        }
        // The fixture opens and is saved with the same requirement.
        let project = Project::from_json(include_str!("../../../schema/fixtures/delete_table_rows.rgis")).unwrap();
        assert_eq!(project.tasks[0].steps[0].command, "edit.delete");
        assert_eq!(serde_json::to_value(&project).unwrap()["requires"], json!(["delete-table-rows"]));
    }

    /// `command` with `run` as its parameters, saved as [`saved_requires_of_inline_graph`] saves it.
    fn saved_requires_of_inline(command: &str, run: &Value) -> Vec<Option<Value>> {
        let script = format!("# Run\n{command} {run}");
        let base = serde_json::to_value(Project::default()).unwrap();
        [
            ("tasks", json!([{"name": "Task", "steps": [{"title": "Run", "command": command, "params": run}]}])),
            ("tasks", json!([{"name": "Script", "steps": [{"title": "Run", "command": "script.run", "params": {"script": script}}]}])),
            ("notebooks", json!([{"name": "Notebook", "cells": [{"kind": "code", "source": script}]}])),
            ("gp_history", json!([{"tool": "Run", "params": {}, "command": [command, run], "ok": true, "messages": [], "millis": 0}])),
        ]
        .into_iter()
        .map(|(field, value)| {
            let mut document = base.clone();
            document[field] = value;
            let project = Project::from_json(&document.to_string()).unwrap();
            serde_json::to_value(&project).unwrap().get("requires").cloned()
        })
        .collect()
    }

    fn graph_of_one_tool(tool: &str, params: Value) -> Value {
        json!({"graph": {"nodes": [{"id": "n", "kind": "tool", "tool": tool, "params": params}]}})
    }

    /// A saved command that runs a graph given inline requires what its tool nodes would as
    /// saved steps, wherever the command is saved (#2758); one that needs nothing, none.
    #[test]
    fn an_inline_model_graph_requires_what_its_tool_nodes_do() {
        for (capability, tool, needs, needs_not) in [
            ("dggs-system", "a5Grid", json!({"system": "H3"}), json!({"system": "A5"})),
            ("raster-pmtiles-format", "rasterToPmtiles", json!({"format":"WebP"}), json!({})),
            ("dggs-system", "a5Aggregate", json!({"system": "Hexagon"}), json!({})),
            ("dggs-system", "A5 Grid", json!({"system": "S2"}), json!({"system": null})),
            ("tabulate-intersection-unit", "tabulateIntersection", json!({"areaUnit": "ac"}), json!({"areaUnit": "km2"})),
            (
                "tabulate-intersection-empty-zones",
                "tabulateIntersection",
                json!({"includeEmptyZones": true}),
                json!({"includeEmptyZones": false}),
            ),
            // As for a saved model's graph (`slope_percent_capability_follows_saved_executables`);
            // no tool node runs a raster function, so this is parity, not a reachable run.
            ("slope-percent", "raster.function", json!({"function": "slope", "units": "percent"}), json!({"function": "slope"})),
        ] {
            for (index, saved) in saved_requires_of_inline_graph(&graph_of_one_tool(tool, needs.clone())).into_iter().enumerate() {
                assert_eq!(saved, Some(json!([capability])), "{tool} {needs} in container {index}");
            }
            for (index, saved) in saved_requires_of_inline_graph(&graph_of_one_tool(tool, needs_not.clone())).into_iter().enumerate() {
                assert_eq!(saved, None, "{tool} {needs_not} in container {index}");
            }
        }
    }

    /// `model.new` and `model.save` take a graph inline too, and `model.new` its steps: each
    /// requires what its tools do, in every container; the default option, nothing.
    #[test]
    fn an_inline_graph_or_steps_of_model_new_or_save_requires_what_its_tools_do() {
        for (system, expected) in [("H3", Some(json!(["dggs-system"]))), ("A5", None)] {
            let graph = graph_of_one_tool("a5Grid", json!({"system": system}));
            let steps = json!({"steps": [{"tool": "a5Grid", "params": {"system": system}}]});
            for (command, params) in [("model.new", &graph), ("model.save", &graph), ("model.new", &steps)] {
                for (index, saved) in saved_requires_of_inline(command, params).into_iter().enumerate() {
                    assert_eq!(saved, expected, "{command} {params} in container {index}");
                }
            }
        }
    }

    #[test]
    fn dbf_encoding_capability_follows_saved_imports() {
        for (command, params, needs) in [
            ("layer.addData", json!({"path": "places.geojson", "encoding": 932}), false),
            ("layer.addData", json!({"path": "places.dbf", "encoding": true}), false),
            ("layer.addDataBytes", json!({"fileName": "places.PNG", "encoding": 932}), false),
            ("layer.addDataBytes", json!({"fileName": " places.ZIP ", "encoding": 932}), true),
            ("layer.addDownload", json!({"url": "https://example.org/places.parquet", "encoding": 932}), false),
            ("layer.addDownload", json!({"url": "https://example.org/download", "encoding": 932}), true),
            ("layer.addUrl", json!({"url": "https://example.org/places.DBF?file=other.csv", "encoding": 932}), true),
            ("layer.addUrl", json!({"url": "https://example.org/map.tif", "encoding": 932}), false),
        ] {
            let requires = needs.then(|| json!([crate::project::DBF_ENCODING]));
            for saved in saved_requires_of_inline(command, &params) {
                assert_eq!(saved, requires, "{command} {params}");
            }
        }
    }

    #[test]
    fn lidar_crs_capability_follows_content_sniffed_downloads() {
        let long_city = format!("https://example.org/{}.city.json", "x".repeat(120));
        let detected = crate::cmd::layer::url_file_name(&long_city, b"LASF").unwrap();
        assert!(rustgis_data::lidar::is_lidar_name(&detected), "{detected}");
        for (url, crs, needs) in [
            ("https://example.org/download?id=1", "EPSG:31980", [true, true]),
            ("https://example.org/survey.LAZ?download=1", "EPSG:31980", [true, true]),
            ("https://example.org/survey.geojson", "EPSG:31980", [false, false]),
            ("https://example.org/survey.city.json", "EPSG:31980", [false, false]),
            ("https://example.org/survey.city.json ", "EPSG:31980", [false, true]),
            (long_city.as_str(), "EPSG:31980", [true, true]),
            ("https://example.org/download?id=1", "", [false, false]),
        ] {
            let params = json!({"url": url, "crs": crs});
            for (command, needs) in ["layer.addUrl", "layer.addDownload"].into_iter().zip(needs) {
                // A sniffed address may be an ASCII grid too (`ascii-grid-crs`): only LiDAR's is checked here.
                for saved in saved_requires_of_inline(command, &params) {
                    let lidar =
                        saved.as_ref().and_then(Value::as_array).is_some_and(|r| r.contains(&json!(crate::project::LIDAR_CRS_OVERRIDE)));
                    assert_eq!(lidar, needs, "{command} {params}: {saved:?}");
                }
            }
        }
    }

    /// An address that names no format may serve a GeoParquet (named by its contents), so a `crs`
    /// given it is kept as one; one naming another format isn't.
    #[test]
    fn a_crs_for_an_address_naming_no_format_is_kept() {
        let uses = |id, params| command_uses_parquet_crs_override(id, &params);
        assert!(uses("layer.addUrl", json!({"url": "https://x.org/export", "crs": "EPSG:3857"})));
        assert!(uses("layer.addDownload", json!({"crs": "EPSG:3857"})));
        assert!(!uses("layer.addUrl", json!({"url": "https://x.org/a.geojson", "crs": "EPSG:3857"})));
        assert!(!uses("layer.addUrl", json!({"url": "https://x.org/export"})));
    }

    /// A node of an inline graph is checked as a step of a saved model is, by every capability: one
    /// sample for each entry of `COMMAND_CAPABILITIES`, each requiring exactly its own name, so an
    /// entry added later without a sample fails here. The walk takes a node's id and parameters as
    /// they come, as a saved model's does, so every entry is reachable; only the tool-based ones
    /// (`tabulate*`, `dggs-system`) are also a node a run can run, the rest are parity.
    #[test]
    fn an_inline_graph_node_is_checked_as_a_saved_step_is() {
        let ink_layout = {
            let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_element_ink.rgis")).unwrap();
            serde_json::to_value(&fixture).unwrap()["layouts"][0].to_string()
        };
        let svg = {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD.encode(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 4"/>"#)
        };
        // A profile beside a frame with no section line of its own, so it needs only its own.
        let profile_layout = {
            let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_profile.rgis")).unwrap();
            let mut layout = serde_json::to_value(&fixture).unwrap()["layouts"][0].clone();
            layout["elements"][0]["kind"]["MapFrame"]["sections"] = json!([]);
            layout.to_string()
        };
        let chart = json!({"kind": "chart"});
        let samples: Vec<(&[&str], &str, Value)> = vec![
            (&["model-layer-lists"], "model.new", json!({"steps":[{"tool":"merge","params":{"inputs":["First;Second"]}}]})),
            (&["ascii-grid-crs"], "layer.addData", json!({"path": "grid.asc", "crs": "EPSG:32630"})),
            (&["geotiff-crs"], "layer.addData", json!({"path": "local.tif", "crs": "EPSG:31255"})),
            (&["scan-exif"], "layer.addData", json!({"path": "photo.jpg", "as": "scan"})),
            (&["scan-exif"], "layer.addUrl", json!({"url": "https://x.org/overlay.kmz "})),
            (&["scan-exif"], "layer.addUrl", json!({"url": "https://x.org/photo.PNG?v=3"})),
            (&["scan-exif"], "layer.addDownload", json!({"url": "https://x.org/photo.png", "id": 1})),
            (&["scan-fit"], "raster.georeference", json!({"layer": "plate", "transform": "affine", "points": [], "keepSource": true})),
            (&["scan-turn"], "raster.moveScan", json!({"layer": "plate", "extent": [1, 2, 3, 4], "turn": 30})),
            (&[], "raster.moveScan", json!({"layer": "plate", "extent": [1, 2, 3, 4]})),
            (&[], "raster.moveScan", json!({"layer": "plate", "extent": [1, 2, 3, 4], "turn": 360})),
            (&[], "raster.georeference", json!({"layer": "plate", "transform": "affine", "points": []})),
            (&[], "layer.addData", json!({"path": "roads.kml", "layer": "roads"})),
            (&[], "layer.addDataText", json!({"fileName": "points.kml", "text": "<kml><Placemark/></kml>"})),
            (&["slope-percent"], "raster.function", json!({"function": "slope", "units": "percent"})),
            (&["slope-percent"], "raster.functionChain", json!({"steps": [{"function": "slope", "units": "percent"}]})),
            (&["terrain-method"], "raster.function", json!({"function": "slope", "method": "ground"})),
            (&["terrain-method"], "raster.functionChain", json!({"steps": [{"function": "hillshade", "method": "ground"}]})),
            (&["terrain-edges"], "raster.function", json!({"function": "hillshade", "computeEdges": false})),
            (&["terrain-edges"], "raster.functionChain", json!({"steps": [{"function": "slope", "computeEdges": false}]})),
            (&["terrain-edges"], "raster.function", json!({"function": "slope", "computeEdges": "maybe"})),
            (&["terrain-edges"], "raster.functionChain", json!({"steps": [{"function": "aspect", "computeEdges": "auto"}]})),
            (&[], "raster.function", json!({"function": "hillshade", "computeEdges": true})),
            (&[], "raster.function", json!({"function": "hillshade"})),
            (&[], "raster.function", json!({"function": "slope", "computeEdges": 2})),
            (&[], "raster.function", json!({"function": "threshold", "computeEdges": false})),
            (&[], "raster.function", json!({"function": "threshold", "computeEdges": "maybe"})),
            (&["tabulate-intersection-unit"], "tabulateIntersection", json!({"areaUnit": "ac"})),
            (&["tabulate-intersection-empty-zones"], "tabulateIntersection", json!({"includeEmptyZones": true})),
            (&["layout-element-background"], "layout.update", json!({"element": 1, "background": {}})),
            (&["picture-markers"], "layer.marker", json!({"image": "iVBORw0KGgo"})),
            (&["graticule-mgrs"], "map.graticule", json!({"type": "mgrs"})),
            (&["graticule-on-top"], "map.graticule", json!({"onTop": true})),
            (&["graticule-color"], "map.graticule", json!({"color": "#000000"})),
            (&["snapping-modes"], "edit.snapping", json!({"on": true, "midpoint": false})),
            (&["layout-element-ink"], "layout.import", json!({"text": ink_layout})),
            (&["layout-element-wrap"], "layout.addElement", json!({"kind": "text", "wrap": true})),
            (&["layout-text-block"], "layout.update", json!({"element": 1, "lineSpacing": 1.5})),
            (&["layout-text-polygon"], "layout.update", json!({"element":1,"flowPolygon":[[0,0],[1,0],[0,1]]})),
            (&["layout-text-justify"], "layout.update", json!({"element": 1, "align": "justify"})),
            (&["layout-text-markup"], "layout.update", json!({"element": 1, "markup": true, "text": "**a**"})),
            (&["layout-text-markup", "layout-text-markup-size"], "layout.update", json!({"element": 1, "markup": true})),
            (&["layout-text-markup-size"], "layout.update", json!({"element": 1, "text": "{size=8}a{/size}"})),
            (&["layout-text-literal"], "layout.update", json!({"element": 1, "literal": true})),
            (&["layout-curved-lines"], "layout.update", json!({"element": 1, "points": [[10, 10], [30, 20]]})),
            (&["layout-chart-data"], "layout.addElement", json!({"kind": "chart", "group": "Region"})),
            (&["layout-chart-look"], "layout.update", json!({"element": 1, "values": true})),
            (&["layout-chart-classes"], "layout.update", json!({"element": 1, "classes": true})),
            (&["layout-chart-stack"], "layout.update", json!({"element": 1, "stack": "Kind"})),
            (&["layout-chart-facing"], "layout.update", json!({"element": 1, "mirror": true})),
            (&["layout-chart-outline"], "layout.update", json!({"element": 1, "barOutline": {"width": 1}})),
            (&["layout-chart-treemap"], "layout.update", json!({"element": 1, "form": "treemap"})),
            (&["layout-chart-percent"], "layout.update", json!({"element": 1, "percent": true})),
            (&["layout-chart-range"], "layout.update", json!({"element": 1, "field2": "Kind"})),
            (&["layout-table-look"], "layout.update", json!({"element": 1, "header": false})),
            (&["layout-table-rows"], "layout.update", json!({"element": 1, "selectedOnly": true})),
            (&["layout-table-in-frame"], "layout.update", json!({"element": 1, "inFrameOnly": true})),
            (&["layout-scale-bar-details"], "layout.update", json!({"element": 1, "subdivisions": 2})),
            (&["blank-paper"], "map.basemap", json!({"name": "blank", "color": "#112233"})),
            (&["blank-paper-white"], "map.basemap", json!({"name": "blank", "color": "#FFFFFF"})),
            (&["layout-frame-border"], "layout.update", json!({"element": 1, "border": {}})),
            (&["layout-section"], "layout.update", json!({"element": 1, "section": {"name": "A", "y": 0}})),
            (&["layout-profile"], "layout.import", json!({"text": profile_layout})),
            (&["layout-profile"], "layout.addElement", json!({"kind": "profile"})),
            (&["layout-bivariate"], "layout.addElement", json!({"kind": "bivariate", "layer": "Towns"})),
            (&["layout-bivariate"], "layout.update", json!({"element": 2, "xClasses": null})),
            (&["layout-bivariate"], "layout.addElement", json!({"kind": "bivariate", "shares": null})),
            (&["layout-bivariate", "layout-bivariate-shares"], "layout.addElement", json!({"kind": "bivariate", "shares": true})),
            (&["layout-bivariate", "layout-bivariate-shares"], "layout.update", json!({"element": 2, "shares": false})),
            (&["layout-profile"], "layout.update", json!({"element": 2, "thickness": 20})),
            (&["layout-text-size"], "layout.update", json!({"element": 1, "textSize": 12})),
            (&["layout-legend-fit"], "layout.update", json!({"element": 1, "fit": "adjustSize"})),
            (&["layout-legend-class-labels"], "layout.update", json!({"element": 1, "classLabels": {"a": {"x": "X"}}})),
            (&["layout-legend-hidden-classes"], "layout.update", json!({"element": 1, "hiddenClasses": {"a": ["x"]}})),
            (&["layout-legend-headings"], "layout.update", json!({"element": 1, "headings": [{"text": "H"}]})),
            (&["layout-legend-class-titles"], "layout.update", json!({"element": 1, "classDetails": {"a": {"x": {"title": "T"}}}})),
            (
                &["layout-legend-class-titles", "layout-legend-class-texts"],
                "layout.update",
                json!({"element": 1, "classDetails": {"a": {"x": {"text": "T"}}}}),
            ),
            (&["layout-legend-class-fields"], "layout.update", json!({"element": 1, "classDetails": {"a": {"title": "NAME"}}})),
            (&["layout-legend-patches"], "layout.update", json!({"element": 1, "patches": {"a": {"fill": "#8C8C8C"}}})),
            (&["layout-legend-patches"], "layout.update", json!({"element": 1, "patches": {"a": {"x": {"outline": "#FFFFFF"}}}})),
            (&["layout-legend-counts"], "layout.update", json!({"element": 1, "showCounts": true})),
            (&["layout-legend-nested-sizes"], "layout.update", json!({"element": 1, "sizes": "nested"})),
            (&["layout-extent-indicators"], "layout.addElement", json!({"kind": "extentIndicator", "frame": 1, "of": 2})),
            (&["layout-extent-numbers"], "layout.update", json!({"element": 1, "extentNumbers": true})),
            (&["layout-map-graticule"], "layout.update", json!({"element": 1, "mapGraticule": false})),
            (&["layout-frame-theme"], "layout.update", json!({"element": 1, "theme": "Dry"})),
            (
                &["layout-extent-indicators", "layout-extent-fill"],
                "layout.addElement",
                json!({"kind": "extentIndicator", "frame": 1, "of": 2, "fill": "#FF000040"}),
            ),
            (&["layout-frame-layer-shape"], "layout.addFrame", json!({"shape": {"layer": "Area"}})),
            (&["layout-frame-layer-shape"], "layout.update", json!({"element": 1, "shape": {"layer": "Area", "where": "n = 1"}})),
            (&["layout-frame-layer-shape"], "layout.update", json!({"element": 1, "shape": "circle"})),
            (
                &["layout-frame-layer-shape", "layout-frame-shape-buffer"],
                "layout.addFrame",
                json!({"shape": {"layer": "Area", "buffer": 2}}),
            ),
            (
                &["layout-frame-layer-shape", "layout-frame-shape-buffer"],
                "layout.update",
                json!({"element": 1, "shape": {"layer": "Area", "buffer": -0.5}}),
            ),
            // No buffer, or one the command refuses, gives an older reader nothing to drop.
            (&["layout-frame-layer-shape"], "layout.addFrame", json!({"shape": {"layer": "Area", "buffer": 0}})),
            (&["layout-frame-layer-shape"], "layout.update", json!({"element": 1, "shape": {"layer": "Area", "buffer": null}})),
            (&["layout-frame-layer-shape"], "layout.addFrame", json!({"shape": {"layer": "Area", "buffer": "2"}})),
            (
                &["layout-frame-layer-shape", "layout-frame-shape-selected"],
                "layout.addFrame",
                json!({"shape": {"layer": "Area", "selectedOnly": true}}),
            ),
            (
                &["layout-frame-layer-shape", "layout-frame-shape-selected"],
                "layout.update",
                json!({"element": 1, "shape": {"layer": "Area", "selectedOnly": true}}),
            ),
            (&["layout-frame-layer-shape"], "layout.addFrame", json!({"shape": {"layer": "Area", "selectedOnly": false}})),
            (&["layout-legend-subtitle"], "layout.update", json!({"element": 1, "subtitle": "a"})),
            (&["layout-legend-patch-size"], "layout.update", json!({"element": 1, "patchWidth": 20})),
            (&["layout-legend-patch-shape"], "layout.update", json!({"element": 1, "patchShape": "rounded"})),
            (&["layout-legend-line-patch"], "layout.update", json!({"element": 1, "linePatch": "straight"})),
            (&["layout-legend-scaling"], "layout.update", json!({"element": 1, "pointScale": 2})),
            (&["layout-legend-wrap"], "layout.update", json!({"element": 1, "wrapWidth": 30})),
            (&["layout-legend-font"], "layout.addElement", json!({"kind": "legend", "font": "serif"})),
            (&["layout-legend-level-style"], "layout.update", json!({"element": 1, "labelBold": true})),
            (&["layout-legend-level-style", "layout-legend-level-size"], "layout.update", json!({"element": 1, "labelSizeFactor": 2})),
            (&["layout-legend-order"], "layout.update", json!({"element": 1, "layerOrder": ["a"]})),
            (&["layout-legend-column-breaks"], "layout.update", json!({"element": 1, "columnBreaks": ["a"]})),
            (&["layout-legend-one-row"], "layout.update", json!({"element": 1, "oneRow": true})),
            (&["layout-picture-source"], "layout.update", json!({"element": 1, "path": "logo.png"})),
            (&["layout-picture-clip"], "layout.update", json!({"element": 1, "clip": "circle"})),
            (&["layout-picture-clip"], "layout.addElement", json!({"kind": "picture", "image": "iVBORw0KGgo=", "clip": "rounded"})),
            (&[], "layout.update", json!({"element": 1, "clip": "rectangle"})),
            (&[], "layout.update", json!({"element": 1, "clip": " Rectangle "})),
            (&["layout-picture-clip"], "layout.update", json!({"element": 1, "clip": "rectangle", "radius": 2})),
            (&["layout-picture-clip"], "layout.update", json!({"element": 1, "clip": "star"})),
            (&[crate::project::LIDAR_CRS_OVERRIDE], "layer.addData", json!({"path": "survey.las", "crs": "EPSG:31980"})),
            (&[crate::project::DBF_ENCODING], "layer.addData", json!({"path": "places.shp", "encoding": 932})),
            (&[crate::project::FIELD_TIME_ZONE], "edit.fieldTimeZone", json!({"field": "seen", "zone": "America/Chicago"})),
            (&[], "edit.fieldTimeZone", json!({"field": "seen", "zone": null})),
            (&[crate::project::PARQUET_COLUMNS], "layer.addUrl", json!({"url": "https://x.org/a.parquet", "columns": ["names.primary"]})),
            (&[crate::project::PARQUET_CRS_OVERRIDE], "layer.addData", json!({"path": "a.parquet", "crs": "EPSG:3857"})),
            (&[], "layer.addData", json!({"path": "a.parquet", "crs": ""})),
            (
                &[crate::project::PARQUET_CRS_OVERRIDE],
                "layer.addDataBytes",
                json!({"fileName": " a.parquet ", "data": "", "crs": "EPSG:3857"}),
            ),
            (&[crate::project::PARQUET_CRS_OVERRIDE], "layer.addUrl", json!({"url": "https://x.org/a.parquet?sig=1", "crs": "EPSG:3857"})),
            (&[crate::project::PARQUET_COLUMNS], "overture.add", json!({"theme": "addresses"})),
            (&[crate::project::PARQUET_GEOMETRY_COLUMN], "layer.addData", json!({"path": "a.parquet", "layer": "centroid"})),
            (
                &[crate::project::PARQUET_GEOMETRY_COLUMN],
                "layer.addDataBytes",
                json!({"fileName": " buildings.parquet ", "layer": "centroid"}),
            ),
            (&[], "layer.addData", json!({"path": "a.parquet", "layer": " "})),
            (&[], "overture.add", json!({"theme": "addresses", "columns": []})),
            (&[], "overture.add", json!({"theme": "buildings"})),
            (&[], "overture.add", json!({"theme": "addresses", "tiles": true})),
            (&[], "overture.add", json!({"theme": "addresses", "tiles": "true"})),
            (&[], "overture.add", json!({"theme": "addresses", "tiles": 1})),
            (&["dggs-system"], "a5Grid", json!({"system": "H3"})),
            (&["dggs-system"], "a5Aggregate", json!({"system": "S2"})),
            (&["raster-pmtiles-format"], "rasterToPmtiles", json!({"format":"WebP"})),
            (&["label-weight"], "labels.placement", json!({"weight": 9})),
            (&["label-obstacles"], "labels.placement", json!({"obstacleWeight": 9})),
            (&[crate::project::HEAT_MAP], "layer.aggregation", json!({"shape": "heatmap"})),
            (&[crate::project::POINT_CLUSTERS], "layer.aggregation", json!({"shape": "cluster"})),
            (&[crate::project::FEATURES_MERGED], "layer.mergeFeatures", json!({"layer": "Countries", "on": true})),
            (&[], "layer.mergeFeatures", json!({"layer": "Countries", "on": false})),
            (&[crate::project::POLYGONS_INVERTED], "layer.invertPolygons", json!({"layer": "Countries", "on": true})),
            (&[], "layer.invertPolygons", json!({"layer": "Countries", "on": false})),
            (&[crate::project::POINT_DISPLACEMENT], "layer.aggregation", json!({"shape": "displacement"})),
            (
                &[crate::project::POINT_DISPLACEMENT, crate::project::DISPLACEMENT_CENTRE_OUTLINE],
                "layer.aggregation",
                json!({"shape": "displacement", "centerOutline": false}),
            ),
            (&["unique-keep-order"], "style.add", json!({"text": kept_order_style()})),
            // A heading over Unique Values' classes (#2549), null too: given alone it leaves the
            // classes, which an older reader makes anew. Another symbology takes only a null.
            (&["unique-heading"], "layer.symbology", json!({"type": "unique", "heading": "Kinds"})),
            (&["graduated-normalization"], "layer.symbology", json!({"type":"graduated", "normalization":"pop"})),
            (&["graduated-normalization"], "layer.symbology", json!({"type":"graduated", "normalization":null})),
            (&["unique-heading"], "layer.symbology", json!({"type": "Unique", "heading": null})),
            (&[], "layer.symbology", json!({"type": "single", "heading": null})),
            (&[], "layer.symbology", json!({"type": "unique", "field": "kind"})),
            (&["label-clearance"], "labels.placement", json!({"clearance": 9})),
            (&["label-duplicates"], "labels.placement", json!({"removeDuplicates": 20})),
            (&["label-stack"], "labels.placement", json!({"stack": true})),
            (&["label-shrink"], "labels.placement", json!({"minSize": 6})),
            (&["label-overrun"], "labels.placement", json!({"overrun": 0})),
            (&["label-along-line"], "labels.move", json!({"feature": 1, "along": 0.5})),
            (&[], "labels.class.update", json!({"slide": true})),
            (&["label-repel", "label-repel-breaks"], "labels.placement", json!({"repel": true})),
            (&["label-repel", "label-repel-breaks"], "labels.placement", json!({"repel": {"direction": "y"}})),
            (&["label-repel", "label-repel-breaks"], "labels.placement", json!({"repel": {"breaks": 2}})),
            (&["label-repel", "label-repel-breaks"], "labels.placement", json!({"repel": {"breaks": 1}})),
            (&[], "labels.placement", json!({"repel": false})),
            (&["label-priority"], "labels.placement", json!({"priorityField": "pop_max"})),
            (&["label-priority"], "labels.placement", json!({"priorityReversed": true})),
            (&[], "labels.placement", json!({"priorityField": null, "priorityReversed": false})),
            (&[], "labels.placement", json!({"priorityField": " "})),
            (&["label-callout-line"], "labels.placement", json!({"lineStyle": "underline"})),
            (&[], "labels.placement", json!({"lineStyle": "simple"})),
            (&[], "labels.placement", json!({"lineStyle": null})),
            (&["tile-resampling"], "map.addTiles", json!({"resampling": "nearest"})),
            // Read in any case, as the commands read it; the modes before it need nothing.
            (&["blend-add"], "layer.blend", json!({"layer": "Cities", "mode": "Add"})),
            (&["feature-blend"], "layer.blend", json!({"layer": "Cities", "features": "screen"})),
            (&["blend-add", "feature-blend"], "layer.blend", json!({"features": "add"})),
            (&[], "layer.blend", json!({"mode": "screen", "features": null})),
            (&["blend-add"], "map.addTiles", json!({"blend": "add"})),
            (&["blend-tones"], "layer.blend", json!({"layer": "Relief", "mode": "softlight"})),
            (&["feature-blend", "blend-tones"], "layer.blend", json!({"features": "hardLight"})),
            (&["blend-tones"], "map.addTiles", json!({"blend": "color"})),
            (&["blend-tones"], "map.setTiles", json!({"index": 0, "blend": "luminosity"})),
            (&["blend-add"], "map.setTiles", json!({"index": 0, "blend": "add"})),
            (&[], "layer.blend", json!({"mode": "screen"})),
            (&[], "layer.blend", json!({"mode": null})),
            (&[], "layer.blend", json!({"mode": 4})),
            (&[], "layer.blend", json!({"blend": "add"})),
            (&[], "map.setTiles", json!({"index": 0, "blend": "multiply"})),
            (&["tile-source-style"], "map.setTiles", json!({"layers": ["roads"]})),
            (&["tile-source-style"], "map.setTiles", json!({"styleLayers": null})),
            (&[], "map.addTiles", json!({"layers": ["roads"]})),
            (&["pmtiles-flavour"], "map.addTiles", json!({"flavour": "light"})),
            (&[], "map.addTiles", json!({"flavour": null})),
            (&["raster-mosaic-operator"], "raster.mosaic", json!({"inputs": ["a", "b"], "operator": "mean"})),
            (&[], "raster.mosaic", json!({"inputs": ["a", "b"], "operator": "first"})),
            (&[], "raster.mosaic", json!({"inputs": ["a", "b"], "operator": null})),
            (&[], "raster.mosaic", json!({"inputs": ["a", "b"]})),
            (&["tile-mask"], "map.setTiles", json!({"index": 0, "mask": "Countries"})),
            (&["earth-engine-source"], "ee.add", json!({"expression": {"result": "0", "values": {"0": {}}}})),
            (&["earth-engine-source"], "ee.renew", json!({})),
            (&["earth-engine-composite"], "ee.composite", json!({"collection": "MODIS/061/MOD11A1"})),
            (&[], "map.setTiles", json!({"index": 0, "mask": null})),
            (&[], "map.setTiles", json!({"index": 0, "mask": " "})),
            (&["tile-mask"], "map.addTiles", json!({"url": "https://tiles.example.com/{z}/{x}/{y}.png", "mask": "Countries"})),
            (&[], "map.addTiles", json!({"url": "https://tiles.example.com/{z}/{x}/{y}.png", "mask": null})),
            (&[], "map.addTiles", json!({"url": "https://tiles.example.com/{z}/{x}/{y}.png", "mask": " "})),
            (&["tile-mask"], "service.add", json!({"url": "https://maps.example.com/wms", "layer": "roads", "mask": "Countries"})),
            (&[], "service.add", json!({"url": "https://maps.example.com/wms", "layer": "roads", "mask": null})),
            (&[], "service.add", json!({"url": "https://maps.example.com/wms", "layer": "roads", "mask": " "})),
            (&["raster-scaled"], "map.setTiles", json!({"index": 0, "scaled": true})),
            (&["raster-scaled"], "layer.addUrl", json!({"url": "https://x.org/b.tif", "cube": true, "scaled": true})),
            (&[], "map.setTiles", json!({"index": 0, "scaled": false})),
            (&["tile-style-file"], "map.addTiles", json!({"url": "/data/maps/style.json"})),
            (&["layout-page-color"], "layout.page", json!({"color": "#0B1B2B"})),
            (&["layout-day-first-date"], "layout.page", json!({"date": "dd/mm/yyyy"})),
            (&["layout-day-first-date", "layout-publication-language"], "layout.publication", json!({"language": "pt"})),
            (&["layout-publication-scale"], "layout.publication", json!({"scale": 9000})),
            (&["layout-publication-locator-map"], "layout.publication", json!({"locator": "inset", "locatorMap": "Context"})),
            (&["layout-text-statistics"], "layout.addElement", json!({"kind": "text", "text": "{count:Cities}"})),
            (&["layout-publication-parts"], "layout.publication", json!({"grid": "none"})),
            (&["layout-publication-legend"], "layout.publication", json!({"legend": "none"})),
            (&["layout-publication-crs"], "layout.publication", json!({"crs": "EPSG:3857"})),
            (&["shaded-relief-shadow-softness"], "raster.symbology", json!({"type": "shadedRelief", "shadowSoftness": 1.5})),
            // `null` is the default an older reader draws.
            (&[], "raster.symbology", json!({"type": "shadedRelief", "shadowSoftness": null})),
            (&["shaded-relief-aerial"], "raster.symbology", json!({"type": "shadedRelief", "aerial": 0.6})),
            // null and 0 are the none an older reader draws.
            (&[], "raster.symbology", json!({"type": "shadedRelief", "aerial": null})),
            (&[], "raster.symbology", json!({"type": "shadedRelief", "aerial": 0})),
            // Read as the command reads it: a numeric string is its number, so "0" is none too.
            (&[], "raster.symbology", json!({"type": "shadedRelief", "aerial": "0"})),
            (&["shaded-relief-aerial"], "raster.symbology", json!({"type": "shadedRelief", "aerial": "0.5"})),
            // The texture (#3146): null, 0 and a refused value are the none an older reader draws.
            (&["shaded-relief-rock-hachures"], "raster.symbology", json!({"type": "shadedRelief", "rockHachures": {}})),
            // Colours at fixed values (#4002), read as the command reads them.
            (&["raster-color-stops"], "raster.symbology", json!({"type": "shadedRelief", "stops": [[0, "#000000"], [9, "#FFFFFF"]]})),
            (&["raster-color-stops"], "raster.symbology", json!({"stops": [[0, "#000000"], [9, "#FFFFFF"]]})),
            (&["raster-color-stops"], "raster.symbology", json!({"type": "stretch", "stepped": true})),
            (&[], "raster.symbology", json!({"type": "stretch", "stops": null})),
            (&[], "raster.symbology", json!({"type": "stretch", "stops": [[9, "#000000"], [0, "#FFFFFF"]]})),
            (&[], "raster.symbology", json!({"type": "classify", "stops": [[0, "#000000"], [9, "#FFFFFF"]]})),
            (
                &["raster-relief-preset", "raster-color-stops"],
                "raster.reliefPreset",
                json!({"preset": "Mine", "settings": {"stops": [[0, "#000000"], [9, "#FFFFFF"]]}}),
            ),
            (&["shaded-relief-texture"], "raster.symbology", json!({"type": "shadedRelief", "texture": 0.65})),
            (&["shaded-relief-texture"], "raster.symbology", json!({"type": "hillshade", "texture": "1"})),
            (&[], "raster.symbology", json!({"type": "shadedRelief", "texture": null})),
            (&[], "raster.symbology", json!({"type": "shadedRelief", "texture": 0})),
            (&[], "raster.symbology", json!({"type": "shadedRelief", "texture": 1.5})),
            (&[], "raster.symbology", json!({"type": "stretch", "texture": 0.65})),
            // Flat ground's detail, read with the command's parser: an object's missing amount is
            // the default's; false, null and an amount of 0 are the none an older reader draws, and
            // a refused one is never saved.
            (&["shaded-relief-flats"], "raster.symbology", json!({"type": "shadedRelief", "flats": {"amount": 0.5, "size": 4}})),
            (&["shaded-relief-light-color"], "raster.symbology", json!({"type": "shadedRelief", "sunColor": "#FFFBF3"})),
            (&["shaded-relief-light-color"], "raster.symbology", json!({"type": "shadedRelief", "shadowColor": "#95A7BB"})),
            // White (null), a colour refused and another renderer: what an older reader draws.
            (&[], "raster.symbology", json!({"type": "shadedRelief", "sunColor": null, "shadowColor": null})),
            (&[], "raster.symbology", json!({"type": "shadedRelief", "sunColor": "#000000"})),
            (&[], "raster.symbology", json!({"type": "stretch", "sunColor": "#FFFBF3"})),
            // Commands an older reader doesn't have, whatever they are given.
            (&["raster-relief-preset"], "raster.reliefPreset", json!({"preset": "classic"})),
            (&["raster-relief-preset"], "raster.saveReliefPreset", json!({"remove": "Mine"})),
            // A recorded preset step whose settings colour the light needs that too; white (null)
            // and a colour refused don't.
            (
                &["shaded-relief-light-color", "raster-relief-preset"],
                "raster.reliefPreset",
                json!({"preset": "Mine", "settings": {"sunColor": "#FFFBF3"}}),
            ),
            (
                &["raster-relief-preset"],
                "raster.reliefPreset",
                json!({"preset": "Mine", "settings": {"sunColor": null, "shadowColor": null}}),
            ),
            (&["raster-relief-preset"], "raster.reliefPreset", json!({"preset": "Mine", "settings": {"shadowColor": "#000000"}})),
            // A command an older reader doesn't have, whatever it is given.
            (&["raster-tone-curve"], "raster.curve", json!({"reset": true})),
            (&["raster-tone-curve"], "raster.saveCurve", json!({"path": "c.acv"})),
            (&["shaded-relief-adapt"], "raster.symbology", json!({"type": "shadedRelief", "adapt": 30})),
            // null, 0, a turn refused and another renderer light from one azimuth, as an older reader does.
            (&[], "raster.symbology", json!({"type": "shadedRelief", "adapt": null})),
            (&[], "raster.symbology", json!({"type": "shadedRelief", "adapt": "0"})),
            (&[], "raster.symbology", json!({"type": "shadedRelief", "adapt": 60})),
            (&[], "raster.symbology", json!({"type": "stretch", "adapt": 30})),
            // A recorded preset step whose settings adapt the light needs that too; none, null or 0 don't.
            (&["shaded-relief-adapt", "raster-relief-preset"], "raster.reliefPreset", json!({"preset": "Mine", "settings": {"adapt": 30}})),
            (&["raster-relief-preset"], "raster.reliefPreset", json!({"preset": "Mine", "settings": {"adapt": 0}})),
            (&["raster-relief-preset"], "raster.reliefPreset", json!({"preset": "Mine", "settings": {"adapt": null}})),
            (&["shaded-relief-flats"], "raster.symbology", json!({"type": "shadedRelief", "flats": {}})),
            (&["shaded-relief-flats"], "raster.symbology", json!({"type": "hillshade", "flats": {"amount": "0.5"}})),
            (&[], "raster.symbology", json!({"type": "shadedRelief", "flats": {"amount": 0}})),
            (&[], "raster.symbology", json!({"type": "shadedRelief", "flats": {"amount": "0"}})),
            (&[], "raster.symbology", json!({"type": "shadedRelief", "flats": false})),
            (&[], "raster.symbology", json!({"type": "shadedRelief", "flats": null})),
            (&[], "raster.symbology", json!({"type": "shadedRelief", "flats": {"amount": 2}})),
            (&[], "raster.symbology", json!({"type": "stretch", "flats": {"amount": 0.5}})),
            // Only a Shaded Relief draws them, its type read as the command reads it: left out, the
            // command draws a stretch, which an older reader draws the same.
            (&[], "raster.symbology", json!({"type": "stretch", "aerial": 0.6, "shadowSoftness": 1.5})),
            (&[], "raster.symbology", json!({"aerial": 0.6, "shadowSoftness": 1.5})),
            (&["shaded-relief-aerial"], "raster.symbology", json!({"type": "hillshade", "aerial": 0.6})),
            (&["shaded-relief-shadow-softness"], "raster.symbology", json!({"type": "Shaded Relief", "shadowSoftness": 1.5})),
            // The default softness, 5, is kept as none, which an older reader draws; a numeric
            // string is its number.
            (&[], "raster.symbology", json!({"type": "shadedRelief", "shadowSoftness": 5})),
            (&[], "raster.symbology", json!({"type": "shadedRelief", "shadowSoftness": "5"})),
            (&["shaded-relief-shadow-softness"], "raster.symbology", json!({"type": "shadedRelief", "shadowSoftness": "1.5"})),
            (&["shaded-relief-terrain-type"], "raster.symbology", json!({"type": "shadedRelief", "terrain": -0.6})),
            (&["shaded-relief-terrain-type"], "raster.symbology", json!({"type": "Shaded Relief", "terrain": "0.6"})),
            // null and 0 (a numeric string too) light as an older reader does; only a Shaded
            // Relief, its type read as the command reads it (left out, a stretch), reads the key.
            (&[], "raster.symbology", json!({"type": "shadedRelief", "terrain": null})),
            (&[], "raster.symbology", json!({"type": "hillshade", "terrain": "0"})),
            (&[], "raster.symbology", json!({"type": "stretch", "terrain": 0.6})),
            (&[], "raster.symbology", json!({"terrain": 0.6})),
            // A generalisation, its size in metres; null and 0 are the none an older reader draws,
            // and one refused is never saved.
            (&["shaded-relief-generalize"], "raster.symbology", json!({"type": "shadedRelief", "generalize": 120})),
            (&["shaded-relief-generalize"], "raster.symbology", json!({"type": "hillshade", "generalize": "60"})),
            (&[], "raster.symbology", json!({"type": "shadedRelief", "generalize": null})),
            (&[], "raster.symbology", json!({"type": "shadedRelief", "generalize": "0"})),
            (&[], "raster.symbology", json!({"type": "shadedRelief", "generalize": -5})),
            (&[], "raster.symbology", json!({"type": "stretch", "generalize": 120})),
            (&["layer-raster-mask"], "layer.mask", json!({"mask": {"raster": "Slope", "min": 25}})),
            (&[], "layer.mask", json!({"mask": "Countries"})),
            (&[], "layer.mask", json!({"mask": null})),
            (&[crate::project::FILL_LEVELS], "layer.fillLayers", json!({"layer": "Lakes", "fills": [{"color": "#336699", "level": 2}]})),
            (&[], "layer.fillLayers", json!({"layer": "Lakes", "fills": [{"color": "#336699", "level": null}]})),
            (&[crate::project::FILL_LEVELS], "layer.strokeLevels", json!({"layer": "Lakes", "outlineLevel": 1})),
            (&[], "layer.strokeLevels", json!({"layer": "Lakes", "on": true})),
            // null puts the outlines back with the fills, but in a step an older reader refuses.
            (&[crate::project::FILL_LEVELS], "layer.strokeLevels", json!({"layer": "Lakes", "outlineLevel": null})),
            (&["layer-shadow"], "layer.shadow", json!({"dx": 2})),
            (&["layer-shadow"], "layer.shadow", json!({"off": true})),
            (&["layer-glow"], "layer.glow", json!({"spread": 2})),
            (&["layer-glow"], "layer.glow", json!({"off": true})),
            (&["layer-joins"], "layer.addJoin", json!({"field": "id", "joinTable": "census"})),
            (&["layer-joins"], "layer.removeJoin", json!({})),
            (&[crate::project::MAP_THEMES], "map.theme.add", json!({"name": "Day"})),
            (&[crate::project::MAP_THEMES], "map.theme.apply", json!({"name": "Day"})),
            (&["layer-tone"], "layer.tone", json!({"saturation": -100})),
            (&["layer-tone"], "layer.tone", json!({"reset": true})),
            (&["layer-tone", "layer-tone-mask"], "layer.tone", json!({"saturation": -100, "mask": {"layer": "Area"}})),
            (&["layer-tone", "layer-tone-mask"], "layer.tone", json!({"mask": null})),
            (&["layer-credit"], "layer.credit", json!({"credit": "Example Agency"})),
            (&["layer-credit"], "layer.credit", json!({"credit": ""})),
            (&["layer-credit"], "layer.credit", json!({"credit": null})),
            (&["grads-grid"], "layer.addData", json!({"path": "W.ctl", "variable": "rr"})),
            (&["grads-grid"], "layer.addUrl", json!({"url": "https://example.com/W.ctl", "index": {"time": 1}})),
            (&["grads-grid"], "layer.addData", json!({"path": "W.bin", "ctl": "DSET ^W.bin", "variable": "rr"})),
            (&["grads-grid"], "layer.repairSource", json!({"path": "W.ctl", "table": "rr[time=1]"})),
            (&["grads-grid"], "layer.repairSource", json!({"path": "W.ctl", "table": "grads:[level=2]"})),
            (&[], "layer.repairSource", json!({"path": "W.ctl"})),
            (&[], "layer.repairSource", json!({"path": "W.ctl", "table": " "})),
            (&[], "layer.repairSource", json!({"path": "W.gpkg", "table": "rr"})),
            (&[], "layer.addData", json!({"path": "W.ctl", "variable": null})),
            (&[], "layer.addData", json!({"path": "W.ctl", "variable": " ", "index": {"level": null}})),
            (&[], "layer.addData", json!({"path": "grid.asc", "variable": "rr"})),
            (&["add-data-credit"], "layer.addData", json!({"path": "sites.geojson", "credit": "Example Agency"})),
            (&["add-data-credit"], "layer.addData", json!({"path": "sites.geojson", "credit": ""})),
            (&[], "layer.addData", json!({"path": "sites.geojson", "credit": null})),
            (&["add-data-credit"], "layer.addDataBytes", json!({"fileName": "sites.geojson", "data": "", "credit": "Example Agency"})),
            (&["add-data-credit"], "layer.addDataBytes", json!({"fileName": "sites.geojson", "data": "", "credit": ""})),
            (&[], "layer.addDataBytes", json!({"fileName": "sites.geojson", "data": ""})),
            // An SVG image is a picture marker as well, in a node as in a saved command.
            (&["picture-markers", "svg-markers"], "layer.marker", json!({"image": svg})),
            (&[], "buffer", json!({"input": "Cities", "distance": 1})),
            (&[], "layout.addElement", chart),
            (&["layout-colorbar-labels"], "layout.addElement", json!({"kind": "colorbar", "decimals": 2})),
            (&["layout-north-arrow-font"], "layout.addElement", json!({"kind": "northArrow", "font": "serif"})),
            (&["layout-scale-bar-font"], "layout.addElement", json!({"kind": "scaleBar", "font": "serif"})),
            (&["layout-scale-bar-halo"], "layout.addElement", json!({"kind": "scaleBar", "halo": true})),
            (&["layout-scale-bar-division-value"], "layout.addElement", json!({"kind": "scaleBar", "divisionValue": 200})),
            (&["layout-north-arrow-halo"], "layout.addElement", json!({"kind": "northArrow", "halo": true})),
            (
                &["layout-north-arrow-svg"],
                "layout.addElement",
                json!({"kind": "northArrow", "svg": "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\"><rect width=\"10\" height=\"10\"/></svg>"}),
            ),
            (&["layout-text-halo"], "layout.addElement", json!({"kind": "text", "halo": true})),
            (&["layout-text-outline"], "layout.addElement", json!({"kind": "text", "outline": {"width": 1}, "fill": "none"})),
            (&["layout-text-hatch"], "layout.addElement", json!({"kind": "text", "fill": {"hatch": {"angle": 45}}})),
            (&["layout-text-hatch"], "layout.addElement", json!({"kind": "dynamicText", "fill": "hatch"})),
            (&["layout-legend-halo"], "layout.addElement", json!({"kind": "legend", "halo": true})),
            (&["layout-element-rotation"], "layout.addElement", json!({"kind": "rectangle", "rotation": 30})),
            (&["layout-element-anchor"], "layout.addElement", json!({"kind": "rectangle", "anchor": {"frame": 1, "lon": 0, "lat": 0}})),
            (&["layout-element-shadow"], "layout.update", json!({"element": 1, "shadow": {}})),
            (&[], "layout.update", json!({"element": 1, "shadow": null})),
            (&["layout-element-shadow"], "layout.addElement", json!({"kind": "rectangle", "shadow": {}})),
            (&["layout-element-shadow", "layout-ellipse-shadow"], "layout.addElement", json!({"kind": "circle", "shadow": {}})),
            (
                &["layout-element-background", "layout-element-shadow", "layout-frame-picture-text-shadow"],
                "layout.addElement",
                json!({"kind": "text", "background": {}, "shadow": {}}),
            ),
            (&["layout-element-shadow", "layout-frame-picture-text-shadow"], "layout.addElement", json!({"kind": "picture", "shadow": {}})),
            (&[], "layout.addElement", json!({"kind": "rectangle", "shadow": null})),
            (
                &["layout-element-shadow", "layout-ellipse-shadow"],
                "layout.import",
                json!({"text": json!({"name": "L", "width": 100, "height": 80,
                "elements": [{"id": 1, "name": "E", "x": 10, "y": 10, "w": 40, "h": 20,
                    "kind": {"Ellipse": {"fill": [255, 255, 255, 255], "outline": [0, 0, 0, 255], "width": 0.5}}, "shadow": {}}]}).to_string()}),
            ),
            (&["layout-grid-halo"], "layout.addElement", json!({"kind": "grid", "halo": false})),
            (
                &["layout-section", "layout-section-line"],
                "layout.addElement",
                json!({"kind": "section", "direction": "line", "from": [0, 0], "to": [1, 1]}),
            ),
            (&["layout-profile", "layout-section-line"], "layout.addElement", json!({"kind": "profile", "exaggeration": 5})),
            (&["layout-profile", "layout-profile-fills"], "layout.addElement", json!({"kind": "profile", "fills": {"layer": "Geology"}})),
            (&["layout-section-scale"], "layout.update", json!({"element": 2, "scale": "frame"})),
            (
                &["layout-profile", "layout-profile-highlight"],
                "layout.addElement",
                json!({"kind": "profile", "highlight": {"from": 1, "to": 2}}),
            ),
            (
                &["layout-section", "layout-section-line", "layout-section-points"],
                "layout.addElement",
                json!({"kind": "section", "direction": "path", "points": [[0, 0], [1, 1]]}),
            ),
            (&["layout-grid-labels-outside"], "layout.addElement", json!({"kind": "grid", "labelPosition": "outside"})),
            (&["layout-grid-step-y"], "layout.addElement", json!({"kind": "grid", "step": 10, "stepY": 5})),
            // Classify by bounds typed by hand (#4074): breaks alone mean manual, and manual alone
            // keeps the layer's; a worked-out method or another renderer is what an older reader runs.
            (&["raster-classify-manual"], "raster.symbology", json!({"type": "classify", "method": "manual", "breaks": [5, 10]})),
            (&["raster-classify-manual"], "raster.symbology", json!({"type": "classify", "breaks": [5]})),
            (&["raster-classify-manual"], "raster.symbology", json!({"type": "Classify", "method": "manual"})),
            (&[], "raster.symbology", json!({"type": "classify", "method": "quantile", "classes": 4})),
            (&[], "raster.symbology", json!({"type": "stretch", "method": "manual"})),
            (&["layout-multi-grid"], "layout.addElement", json!({"kind": "grid", "index": 1})),
            // An arrow on a line stroke (#882 piece 9b); a null one draws the line as before.
            (&["line-arrows"], "layer.lineStrokes", json!({"strokes": [{"width": 1, "arrow": {"heads": "both"}}]})),
            (&[], "layer.lineStrokes", json!({"strokes": [{"width": 1, "arrow": null}]})),
            // A gradient along a line stroke (#2524); a null one draws the line in one colour.
            (&["line-gradients"], "layer.lineStrokes", json!({"strokes": [{"gradient": {"from": "#FF0000", "to": "#0000FF"}}]})),
            (&[], "layer.lineStrokes", json!({"strokes": [{"gradient": null}]})),
            // And its colours by expression; one removed asks for nothing.
            (&["line-gradient-expressions"], "layer.symbolBy", json!({"gradientTo": "'red'"})),
            (&[], "layer.symbolBy", json!({"stroke": "'red'", "gradientFrom": null, "gradientTo": " "})),
            // The values a legend of sizes draws (#3388); null and none ask for the legend's own.
            (&["size-legend-values"], "layer.symbology", json!({"type": "proportional", "field": "pop", "legendValues": [1e6, 5e6]})),
            (&["size-legend-values"], "layer.sizeBy", json!({"field": "pop", "legendValues": [10]})),
            (&[], "layer.sizeBy", json!({"field": "pop", "legendValues": null})),
            (&[], "layer.symbology", json!({"type": "proportional", "field": "pop", "legendValues": []})),
            // A Z factor adjusted to the scale (#4000): only "adjusted", on a Shaded Relief, in a
            // step or a recorded preset; none, null and another renderer are what an older reader runs.
            (&["shaded-relief-z-scaling"], "raster.symbology", json!({"type": "shadedRelief", "zScaling": "adjusted"})),
            (&["shaded-relief-z-scaling"], "raster.symbology", json!({"type": "shadedRelief", "zScaling": " Adjusted "})),
            (&[], "raster.symbology", json!({"type": "shadedRelief", "zScaling": "none"})),
            (&[], "raster.symbology", json!({"type": "shadedRelief", "zScaling": null})),
            (&[], "raster.symbology", json!({"type": "stretch", "zScaling": "adjusted"})),
            (
                &["shaded-relief-z-scaling", "raster-relief-preset"],
                "raster.reliefPreset",
                json!({"preset": "Mine", "settings": {"zScaling": "adjusted"}}),
            ),
            // Tones (#3997): an object of colours, on a Shaded Relief, in a step or a recorded
            // preset; null, false, a refused value and another renderer are what an older reader runs.
            (&["shaded-relief-tones"], "raster.symbology", json!({"type": "shadedRelief", "tones": {"flat": "#E8E0D0"}})),
            (&["shaded-relief-tones"], "raster.symbology", json!({"type": "shadedRelief", "tones": {}})),
            (&[], "raster.symbology", json!({"type": "shadedRelief", "tones": null})),
            (&[], "raster.symbology", json!({"type": "shadedRelief", "tones": false})),
            (&[], "raster.symbology", json!({"type": "shadedRelief", "tones": {"flat": "blue"}})),
            (&[], "raster.symbology", json!({"type": "stretch", "tones": {"flat": "#E8E0D0"}})),
            // A preset passes over a tone's key it doesn't know and applies the rest: it asks for tones.
            (
                &["shaded-relief-tones", "raster-relief-preset"],
                "raster.reliefPreset",
                json!({"preset": "Mine", "settings": {"tones": {"flat": "#E8E0D0", "future": true}}}),
            ),
            (
                &["shaded-relief-tones", "raster-relief-preset"],
                "raster.reliefPreset",
                json!({"preset": "Mine", "settings": {"tones": {"flat": "#E8E0D0"}}}),
            ),
            // Definition query on a standalone table (#4075): targeting "table" requires the
            // capability; a layer query or null "table" does not.
            (&["table-definition-query"], "layer.definitionQuery", json!({"table": 1, "where": "v > 5"})),
            (&["table-definition-query"], "layer.definitionQuery", json!({"table": "Stats", "where": ""})),
            (&[], "layer.definitionQuery", json!({"layer": "Cities", "where": "pop > 1"})),
            (&[], "layer.definitionQuery", json!({"table": null, "where": "pop > 1"})),
            // A selection in a standalone table (#4602), as a definition query on one.
            (&["select-table"], "select.byAttributes", json!({"table": 1, "where": "v > 5"})),
            (&[], "select.byAttributes", json!({"layer": "Cities", "where": "pop > 1"})),
            // Rows deleted from a standalone table (#6501); without one, the selected features are.
            (&["delete-table-rows"], "edit.delete", json!({"table": 1, "rows": [0]})),
            (&[], "edit.delete", json!({"table": null})),
            // Needs attention exclusions: commands and `"excluded": true` on `attention.features`.
            (
                &["attention-exclusions"],
                "attention.exclude",
                json!({"layer": "Parcels", "kind": "geometry-invalid", "scope": "layer", "reason": "ok"}),
            ),
            (&["attention-exclusions"], "attention.include", json!({"layer": "Parcels", "kind": "geometry-invalid", "scope": "layer"})),
            (&["attention-exclusions"], "attention.exclusions", json!({})),
            (&["attention-exclusions"], "attention.features", json!({"layer": "Parcels", "kind": "geometry-invalid", "excluded": true})),
            (&[], "attention.features", json!({"layer": "Parcels", "kind": "geometry-invalid", "excluded": false})),
            (&[], "attention.features", json!({"layer": "Parcels", "kind": "geometry-invalid"})),
        ];
        let mut covered = std::collections::BTreeSet::new();
        for (capability, id, params) in samples {
            let step = [ModelStep { tool: id.into(), params: params.clone() }];
            assert_eq!(model_capabilities(&step, None), capability, "the sample {id} {params} requires exactly its own capability");
            covered.extend(capability.iter().copied());
            for (index, saved) in saved_requires_of_inline_graph(&graph_of_one_tool(id, params.clone())).into_iter().enumerate() {
                // The documents are otherwise empty, so the header names only what the node needs.
                assert_eq!(saved, (!capability.is_empty()).then(|| json!(capability)), "{id} {params} in container {index}");
            }
        }
        let missing: Vec<&str> = COMMAND_CAPABILITIES.iter().map(|&(name, _)| name).filter(|name| !covered.contains(name)).collect();
        assert!(missing.is_empty(), "add a sample for each command capability, missing: {missing:?}");
        // A saved script's step is read as the command reads it too.
        for (key, value, needs) in
            [("aerial", "0", false), ("aerial", "0.5", true), ("shadowSoftness", "5", false), ("shadowSoftness", "1.5", true)]
        {
            for kind in ["shadedRelief", "stretch"] {
                let script = format!(r#"raster.symbology {{"type": "{kind}", "{key}": "{value}"}}"#);
                let uses = if key == "aerial" { command_sets_aerial } else { command_sets_shadow_softness };
                assert_eq!(uses("script.run", &json!({ "script": script })), needs && kind == "shadedRelief", "{kind} {key} {value}");
            }
        }
        for (kind, terrain, needs) in [("shadedRelief", "0", false), ("shadedRelief", "0.6", true), ("stretch", "0.6", false)] {
            let script = format!(r#"raster.symbology {{"type": "{kind}", "terrain": "{terrain}"}}"#);
            assert_eq!(command_sets_terrain_type("script.run", &json!({ "script": script })), needs, "{kind} {terrain}");
        }
        for (kind, metres, needs) in [("shadedRelief", "0", false), ("shadedRelief", "90", true), ("stretch", "90", false)] {
            let script = format!(r#"raster.symbology {{"type": "{kind}", "generalize": "{metres}"}}"#);
            assert_eq!(command_sets_generalize("script.run", &json!({ "script": script })), needs, "{kind} {metres}");
        }
        for (params, needs) in [(r#"{"type": "classify", "breaks": [5]}"#, true), (r#"{"type": "classify", "classes": 4}"#, false)] {
            let script = format!("raster.symbology {params}");
            assert_eq!(command_classes_raster_by_hand("script.run", &json!({ "script": script })), needs, "{params}");
        }
        for (value, needs) in [(r#"{"amount": "0"}"#, false), (r#"{"amount": "0.5"}"#, true)] {
            for kind in ["shadedRelief", "stretch"] {
                let (key, uses) = ("flats", command_sets_flats);
                let script = format!(r#"raster.symbology {{"type": "{kind}", "{key}": {value}}}"#);
                assert_eq!(uses("script.run", &json!({ "script": script })), needs && kind == "shadedRelief", "{kind} {key} {value}");
            }
        }
    }

    /// A style file whose Unique Values classes keep their order (#3319), from the fixture.
    fn kept_order_style() -> String {
        let p = Project::from_json(include_str!("../../../schema/fixtures/unique_keep_order.rgis")).unwrap();
        let l = &p.maps[0].layers[0];
        let item = crate::project::StyleItem {
            name: "Ordered".into(),
            geometry: l.geometry_type(),
            renderer: l.renderer.clone(),
            labels: l.labels.clone(),
            transparency: 0.0,
            stroke_repairs: Default::default(),
            levels_unread: Default::default(),
        };
        serde_json::to_string(&[item]).unwrap()
    }

    /// A saved `style.add` whose style keeps its class order requires `unique-keep-order`, by
    /// `text`, by `data` or in a script line; one that sorts its classes needs nothing (#3367
    /// review): an older reader would add the style with the classes sorted.
    #[test]
    fn a_saved_style_add_that_keeps_a_class_order_requires_it() {
        use base64::Engine;
        let needs = |params: Value| model_capabilities(&[ModelStep { tool: "style.add".into(), params }], None);
        let style = kept_order_style();
        let data = base64::engine::general_purpose::STANDARD.encode(&style);
        assert_eq!(needs(json!({"text": style})), ["unique-keep-order"]);
        assert_eq!(needs(json!({"data": data})), ["unique-keep-order"]);
        let line = format!("style.add={}", json!({"text": style}));
        let script = model_capabilities(&[ModelStep { tool: "script.run".into(), params: json!({"script": line}) }], None);
        assert_eq!(script, ["unique-keep-order"]);
        let sorted = style.replace("\"keep_order\":true", "\"keep_order\":false");
        assert_ne!(sorted, style);
        assert!(needs(json!({"text": sorted})).is_empty());
    }

    /// A style file stays the bare list while its styles use nothing an older reader would apply
    /// them without. One keeping a class order gets a header requiring it: `style.add` reads its
    /// styles back, a saved step adding it requires the same, a reader that doesn't know the
    /// capability refuses it naming it, and one reading only the list refuses it too.
    #[test]
    fn a_style_file_has_a_header_only_when_its_styles_require_something() {
        let ordered: Vec<crate::project::StyleItem> = serde_json::from_str(&kept_order_style()).unwrap();
        let text = String::from_utf8(style_file_within(&ordered, Output::UNLIMITED).unwrap()).unwrap();
        let file: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(file["format"], FORMAT);
        assert_eq!(file["requires"], json!(["unique-keep-order"]));
        assert_eq!(style_file_items(&text).unwrap(), ordered);
        let needs = |text: &str| model_capabilities(&[ModelStep { tool: "style.add".into(), params: json!({"text": text}) }], None);
        assert_eq!(needs(&text), ["unique-keep-order"]);
        let future = text.replace("\"unique-keep-order\"", "\"from-the-future\"");
        let refused = style_file_items(&future).unwrap_err();
        assert!(refused.contains("can't read") && refused.contains("from-the-future"), "{refused}");
        assert!(serde_json::from_str::<Vec<crate::project::StyleItem>>(&text).is_err());

        let sorted: Vec<crate::project::StyleItem> =
            serde_json::from_str(&kept_order_style().replace("\"keep_order\":true", "\"keep_order\":false")).unwrap();
        let bare = String::from_utf8(style_file_within(&sorted, Output::UNLIMITED).unwrap()).unwrap();
        assert!(bare.starts_with('['), "{bare}");
        assert_eq!(style_file_items(&bare).unwrap(), sorted);
        assert!(style_file_items(r#"{"format": 2}"#).unwrap_err().starts_with("not a RustGIS style file"));
        assert!(style_file_items(r#"{"styles": []}"#).unwrap_err().starts_with("not a RustGIS style file"));

        // And Add Style takes the header form, as the list.
        let mut s = crate::Session::new(Project::default());
        assert_eq!(s.run("style.add", &json!({"text": text})).unwrap()["added"], 1);
        assert_eq!(s.project.styles, ordered);
        let refused = s.run("style.add", &json!({"text": future})).unwrap_err();
        assert!(refused.contains("from-the-future"), "{refused}");
    }

    /// A key hidden behind a `\u` escape is still found: the text pre-filter parses text that
    /// holds one. A Windows path's escaped backslashes and an escaped quote don't send it to a
    /// parse (#3385 review).
    #[test]
    fn a_key_hidden_by_an_escape_still_requires_its_capability() {
        let needs = |text: &str| model_capabilities(&[ModelStep { tool: "style.add".into(), params: json!({"text": text}) }], None);
        let style = kept_order_style();
        let hidden = style.replace("\"keep_order\"", "\"\\u006beep_order\"");
        assert_ne!(hidden, style);
        assert_eq!(needs(&hidden), ["unique-keep-order"]);
        assert!(may_hide_a_key(r#"{"a":"\u006b"}"#));
        assert!(may_hide_a_key(r#"{"a":"\\\u006b"}"#), "an escaped backslash, then an escape");
        assert!(may_hide_a_key(r#"{"t":"{\\u006beep_order:true}"}"#), "an escape inside a string's JSON");
        assert!(!may_hide_a_key(r#"{"path":"C:\\Users\\me\\unique.rgis","say":"\"quoted\""}"#));
        assert!(!may_hide_a_key("{}"));
    }

    /// A project text whose saved step adds a kept-order style from base64 `data`, with no
    /// `keep_order` written out and only a Windows path's backslashes, still requires it (#3433
    /// review): the pre-filter lets a `data` key through to the parse.
    #[test]
    fn a_step_adding_a_kept_order_style_by_data_requires_it_without_the_key_written() {
        use base64::Engine;
        let data = base64::engine::general_purpose::STANDARD.encode(kept_order_style());
        let step = json!({"title": "C:\\styles", "command": "style.add", "params": {"data": data}});
        let text = with_tasks(json!([{"name": "Add", "steps": [step]}]));
        assert!(!text.contains("keep_order") && !may_hide_a_key(&text), "{text}");
        let needs = |text: &str| model_capabilities(&[ModelStep { tool: "project.openText".into(), params: json!({"text": text}) }], None);
        assert_eq!(needs(&text), ["unique-keep-order"]);
        // Nested as a string inside another project's step, its `data` key is escaped.
        let outer =
            with_tasks(json!([{"name": "Open", "steps": [{"title": "Open", "command": "project.openText", "params": {"text": text}}]}]));
        assert!(!outer.contains("keep_order"), "{outer}");
        assert_eq!(needs(&outer), ["unique-keep-order"]);
        // Two levels deeper still, its `data` key is escaped seven backslashes deep.
        let open = |text: &str| {
            with_tasks(json!([{"name": "Open", "steps": [{"title": "Open", "command": "project.openText", "params": {"text": text}}]}]))
        };
        let deepest = open(&open(&outer));
        assert!(!deepest.contains("keep_order") && !deepest.contains("data\\\\\\\""), "{deepest}");
        assert_eq!(needs(&deepest), ["unique-keep-order"]);
    }

    /// So does a saved `style.import`, `layer.addLayerFile`, `map.import` or `project.openText`
    /// whose inline layer, map or project keeps one, a file without its header included: an older
    /// reader would take the renderer with the classes sorted (#3367 and #3385 reviews).
    #[test]
    fn a_saved_import_of_a_kept_class_order_requires_it() {
        let text = include_str!("../../../schema/fixtures/unique_keep_order.rgis");
        let project: Value = serde_json::from_str(text).unwrap();
        let layer = project["maps"][0]["layers"][0].to_string();
        let map = project["maps"][0].to_string();
        let needs = |tool: &str, text: &str| model_capabilities(&[ModelStep { tool: tool.into(), params: json!({"text": text}) }], None);
        let imports = [
            ("style.import", text),
            ("style.import", &map),
            ("style.import", &layer),
            ("layer.addLayerFile", &layer),
            ("map.import", &map),
            ("map.import", text),
            ("project.openText", text),
            ("project.fromTemplate", text),
        ];
        for (tool, text) in imports {
            assert_eq!(needs(tool, text), ["unique-keep-order"], "{tool} {}", &text[..40]);
            assert!(needs(tool, &text.replace("\"keep_order\":true", "\"keep_order\":false")).is_empty(), "{tool}");
        }
        // `project.openText` opens its `text`, whatever `data` holds (#3385 review).
        let sorted = text.replace("\"keep_order\":true", "\"keep_order\":false");
        let data = {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD.encode(&sorted)
        };
        let both = |text: &str| {
            let params = json!({"text": text, "data": data});
            model_capabilities(&[ModelStep { tool: "project.openText".into(), params }], None)
        };
        assert_eq!(both(text), ["unique-keep-order"]);
        assert!(both(&sorted).is_empty());
        // A project that opens another one from its own saved step requires what that one keeps.
        let mut outer: Value = serde_json::from_str(&sorted).unwrap();
        outer["tasks"] = json!([{"name": "Open", "steps": [{"title": "Open", "command": "project.openText", "params": {"text": text}}]}]);
        assert_eq!(needs("project.openText", &outer.to_string()), ["unique-keep-order"]);
        // So does one whose own saved step adds a style from base64 `data` (#3385 review).
        let style_data = {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD.encode(kept_order_style())
        };
        let step = |params: Value| json!([{"name": "Add", "steps": [{"title": "Add", "command": "style.add", "params": params}]}]);
        outer["tasks"] = step(json!({"data": style_data}));
        assert_eq!(needs("project.openText", &outer.to_string()), ["unique-keep-order"]);
        let sorted_data = {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD.encode(kept_order_style().replace("\"keep_order\":true", "\"keep_order\":false"))
        };
        outer["tasks"] = step(json!({"data": sorted_data}));
        assert!(needs("project.openText", &outer.to_string()).is_empty());
    }

    /// A saved `style.import`, `layer.addLayerFile`, `map.import`, `project.openText`
    /// or `script.run` whose inline project, map or layer generalises a Shaded Relief (#3145)
    /// requires `shaded-relief-generalize`; one at 0 needs nothing: an older reader would light
    /// every landform (#3425 review).
    #[test]
    fn a_saved_import_of_a_generalised_relief_requires_it() {
        let text = include_str!("../../../schema/fixtures/shaded_relief_generalize.rgis");
        let project: Value = serde_json::from_str(text).unwrap();
        let (layer, map) = (project["maps"][0]["layers"][0].to_string(), project["maps"][0].to_string());
        let needs = |tool: &str, params: Value| model_capabilities(&[ModelStep { tool: tool.into(), params }], None);
        let off = |text: &str| text.replace("\"generalize\":90.0", "\"generalize\":0.0");
        let steps = [("style.import", layer.as_str()), ("layer.addLayerFile", &layer), ("map.import", &map), ("project.openText", text)];
        for (tool, text) in steps {
            assert_eq!(needs(tool, json!({"text": text})), ["shaded-relief-generalize"], "{tool}");
            assert_ne!(off(text), text);
            assert!(needs(tool, json!({"text": off(text)})).is_empty(), "{tool}: at 0");
            let line = format!("{tool} {}", json!({"text": text}));
            assert_eq!(needs("script.run", json!({"script": line})), ["shaded-relief-generalize"], "script.run {tool}");
        }
    }

    /// The same for adapting the light to the landforms (#3149): a saved import whose inline
    /// project, map or layer adapts a Shaded Relief requires `shaded-relief-adapt`, in a script
    /// too; one at 0, or with no `adapt`, needs nothing (#3790 review).
    #[test]
    fn a_saved_import_of_an_adapted_relief_requires_it() {
        let text = include_str!("../../../schema/fixtures/shaded_relief_adapt.rgis");
        let project: Value = serde_json::from_str(text).unwrap();
        let (layer, map) = (project["maps"][0]["layers"][0].to_string(), project["maps"][0].to_string());
        let needs = |tool: &str, params: Value| model_capabilities(&[ModelStep { tool: tool.into(), params }], None);
        let off = |text: &str| text.replace("\"adapt\":30.0", "\"adapt\":0.0");
        let gone = |text: &str| text.replace("\"adapt\":30.0,", "").replace(",\"adapt\":30.0", "");
        let steps = [("style.import", layer.as_str()), ("layer.addLayerFile", &layer), ("map.import", &map), ("project.openText", text)];
        for (tool, text) in steps {
            assert_eq!(needs(tool, json!({"text": text})), ["shaded-relief-adapt"], "{tool}");
            for quiet in [off(text), gone(text)] {
                assert_ne!(quiet, text);
                let quiet = quiet.replace("\"requires\":[\"shaded-relief-adapt\"]", "\"requires\":[]");
                assert!(needs(tool, json!({"text": quiet})).is_empty(), "{tool}: {quiet}");
            }
            let line = format!("{tool} {}", json!({"text": text}));
            assert_eq!(needs("script.run", json!({"script": line})), ["shaded-relief-adapt"], "script.run {tool}");
        }
    }

    /// An inline project requires `shaded-relief-generalize` as the same project saved does: for a
    /// saved step in it that adds a generalised layer from base64 `data`, and for a code cell of its
    /// own notebook that sets one; at 0, in a Markdown cell or in a Python notebook, nothing (#3434
    /// review).
    #[test]
    fn an_inline_project_requires_what_its_steps_and_notebooks_generalise() {
        use base64::Engine;
        let text = include_str!("../../../schema/fixtures/shaded_relief_generalize.rgis");
        let mut project: Value = serde_json::from_str(text).unwrap();
        let layer = project["maps"][0]["layers"][0].to_string();
        // A project of its own that generalises nothing, without its header.
        project.as_object_mut().unwrap().remove("requires");
        project["maps"][0]["layers"][0]["raster"]["style"]["renderer"]["ShadedRelief"].as_object_mut().unwrap().remove("generalize");
        assert!(!project.to_string().contains("generalize"));
        let needs =
            |p: &Value| model_capabilities(&[ModelStep { tool: "project.openText".into(), params: json!({"text": p.to_string()}) }], None);
        assert!(needs(&project).is_empty(), "nothing generalised");
        for (layer, wanted) in [(layer.clone(), true), (layer.replace("\"generalize\":90.0", "\"generalize\":0.0"), false)] {
            let data = base64::engine::general_purpose::STANDARD.encode(&layer);
            let mut with = project.clone();
            with["tasks"] =
                json!([{"name": "Add", "steps": [{"title": "Add", "command": "layer.addLayerFile", "params": {"data": data}}]}]);
            assert_eq!(needs(&with).contains(&"shaded-relief-generalize"), wanted, "base64 layer");
        }
        let line = r#"raster.symbology {"type": "shadedRelief", "generalize": 90}"#;
        for (kind, jupyter, wanted) in [
            ("code", json!(null), true),
            ("markdown", json!(null), false),
            ("code", json!({"metadata": {"kernelspec": {"language": "python"}}}), false),
        ] {
            let mut with = project.clone();
            with["notebooks"] = json!([{"name": "N", "cells": [{"kind": kind, "source": line}], "jupyter": jupyter}]);
            assert_eq!(needs(&with).contains(&"shaded-relief-generalize"), wanted, "{kind} {jupyter}");
        }
    }

    /// A saved step that opens a project from its text requires `layout-extent-numbers` when that
    /// project numbers a frame's outlines, header or not, in a script too; and nothing when it
    /// doesn't.
    #[test]
    fn an_opened_project_that_numbers_outlines_requires_it() {
        let text = include_str!("../../../schema/fixtures/layout_extent_numbers.rgis");
        let mut project: Value = serde_json::from_str(text).unwrap();
        project.as_object_mut().unwrap().remove("requires");
        let on = project.to_string();
        let off = on.replace("\"extent_numbers\":true", "\"extent_numbers\":false");
        assert_ne!(on, off);
        let needs =
            |id: &str, params: Value| model_capabilities(&[ModelStep { tool: id.into(), params }], None).contains(&"layout-extent-numbers");
        for (text, wanted) in [(&on, true), (&off, false), (&on.replace("extent_numbers", "extent\\u005fnumbers"), true)] {
            assert_eq!(needs("project.openText", json!({"text": text})), wanted, "{text}");
            let line = format!("project.openText {}", json!({"text": text}));
            assert_eq!(needs("script.run", json!({"script": line})), wanted, "in a script: {text}");
        }
    }

    /// A saved step that opens a project from its text requires `layout-map-graticule` when that
    /// project hides a frame's map graticule, header or not, in a script too.
    #[test]
    fn an_opened_project_that_hides_a_map_graticule_requires_it() {
        let text = include_str!("../../../schema/fixtures/layout_map_graticule.rgis");
        let mut project: Value = serde_json::from_str(text).unwrap();
        project.as_object_mut().unwrap().remove("requires");
        let on = project.to_string();
        let off = on.replace("\"hide_graticule\":true", "\"hide_graticule\":false");
        assert_ne!(on, off);
        let needs =
            |id: &str, params: Value| model_capabilities(&[ModelStep { tool: id.into(), params }], None).contains(&"layout-map-graticule");
        for (text, wanted) in [(&on, true), (&off, false)] {
            assert_eq!(needs("project.openText", json!({"text": text})), wanted, "{text}");
            let line = format!("project.openText {}", json!({"text": text}));
            assert_eq!(needs("script.run", json!({"script": line})), wanted, "in a script: {text}");
        }
    }

    /// A saved step that opens a project from its text requires `layout-extent-fill` when that
    /// project fills an outline, header or not, in a script too; and nothing when it doesn't.
    #[test]
    fn an_opened_project_that_fills_an_outline_requires_it() {
        let text = include_str!("../../../schema/fixtures/layout_extent_fill.rgis");
        let mut project: Value = serde_json::from_str(text).unwrap();
        project.as_object_mut().unwrap().remove("requires");
        let on = project.to_string();
        let mut off = project.clone();
        let frame = &mut off["layouts"][0]["elements"][0]["kind"]["MapFrame"];
        frame.as_object_mut().unwrap().remove("extent_fill");
        frame["more_extents"][0].as_object_mut().unwrap().remove("fill");
        let off = off.to_string();
        let needs =
            |id: &str, params: Value| model_capabilities(&[ModelStep { tool: id.into(), params }], None).contains(&"layout-extent-fill");
        for (text, wanted) in [(&on, true), (&off, false)] {
            assert_eq!(needs("project.openText", json!({"text": text})), wanted, "{text}");
            let line = format!("project.openText {}", json!({"text": text}));
            assert_eq!(needs("script.run", json!({"script": line})), wanted, "in a script: {text}");
        }
    }

    /// A saved step that opens a project or imports a layout from its text requires
    /// `layout-frame-shape-buffer` when a frame's polygons are buffered there, header or not, in a
    /// script too, its key spelled with escapes or left out (a shape's values in order are read as
    /// well); and only `layout-frame-layer-shape` when they aren't.
    #[test]
    fn a_step_whose_text_buffers_a_frames_shape_requires_it() {
        let mut project: Value = serde_json::from_str(include_str!("../../../schema/fixtures/layout_frame_shape_buffer.rgis")).unwrap();
        project.as_object_mut().unwrap().remove("requires");
        let needs = |id: &str, params: Value| {
            let found = model_capabilities(&[ModelStep { tool: id.into(), params }], None);
            assert!(found.contains(&"layout-frame-layer-shape"), "{found:?}");
            found.contains(&"layout-frame-shape-buffer")
        };
        for (shape, wanted) in [
            (json!({"layer": "Massif", "buffer": 2.5}), true),
            (json!({"layer": "Massif", "buffer": 0}), false),
            (json!({"layer": "Massif"}), false),
            (json!(["Massif", null, 2.5]), true),
            (json!(["Massif", null, 0]), false),
        ] {
            project["layouts"][0]["elements"][0]["kind"]["MapFrame"]["shape"] = json!({"Layer": shape});
            let (opened, layout) = (project.to_string(), project["layouts"][0].to_string());
            for hide in [false, true] {
                let spelled = |text: &str| if hide { text.replace("\"buffer\"", "\"b\\u0075ffer\"") } else { text.to_string() };
                let (opened, layout) = (spelled(&opened), spelled(&layout));
                assert_eq!(needs("project.openText", json!({"text": opened})), wanted, "{opened}");
                assert_eq!(needs("layout.import", json!({"text": layout})), wanted, "{layout}");
                assert_eq!(needs("report.existingTemplate", json!({"text": layout})), wanted, "{layout}");
                let line = format!("project.openText {}", json!({"text": opened}));
                assert_eq!(needs("script.run", json!({"script": line})), wanted, "in a script: {opened}");
            }
        }
    }

    /// `report.existingTemplate` imports a layout file as `layout.import` does, so a step of it
    /// requires what a `layout.import` of the same file does (#3226), by `text` or by `data`. Every
    /// `layout_*` fixture is walked, so a capability added with one and read for `layout.import`
    /// alone fails here.
    #[test]
    fn a_report_template_requires_what_layout_import_does() {
        use base64::Engine;
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema/fixtures");
        let needs = |id: &str, params: Value| -> Vec<&str> {
            let step = [ModelStep { tool: id.into(), params }];
            model_capabilities(&step, None)
        };
        let mut imported = std::collections::BTreeSet::new();
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if !name.starts_with("layout_") || !name.ends_with(".rgis") {
                continue;
            }
            let project = Project::from_json(&std::fs::read_to_string(&path).unwrap()).unwrap();
            for layout in serde_json::to_value(&project).unwrap()["layouts"].as_array().unwrap() {
                let text = layout.to_string();
                let data = base64::engine::general_purpose::STANDARD.encode(&text);
                let required = needs("layout.import", json!({"text": text}));
                assert_eq!(needs("report.existingTemplate", json!({"text": text})), required, "{name} as text");
                assert_eq!(needs("report.existingTemplate", json!({"data": data})), required, "{name} as data");
                imported.extend(required);
            }
        }
        // The fixtures reach each layout capability this RustGIS reads (#3253 follow-up), not
        // a list kept by hand: one added to `CAPABILITIES` with no fixture fails here. A capability
        // only a command asks for, never a saved layout, is named in `ONLY_FOR_COMMANDS`.
        const ONLY_FOR_COMMANDS: [&str; 9] = [
            "layout-legend-class-texts",
            "layout-legend-class-fields",
            "layout-publication-language",
            "layout-publication-scale",
            "layout-publication-locator-map",
            "layout-publication-parts",
            "layout-publication-legend",
            "layout-publication-crs",
            // A path section saved is a path as any other: only a command gives it as `points`.
            "layout-section-points",
        ];
        for name in ONLY_FOR_COMMANDS {
            assert!(crate::project::CAPABILITIES.contains(&name), "{name} is exempt but is not a capability");
        }
        // A capability read from the frames' maps as well as the layout, which a layout imported
        // on its own doesn't bring: `layout_colorbar` (engine tests) checks the project and the
        // layout file ask for it.
        const NEEDS_THE_MAPS: [&str; 1] = ["layout-colorbar-classes"];
        let exempt = |c: &&str| ONLY_FOR_COMMANDS.contains(c) || NEEDS_THE_MAPS.contains(c);
        for name in NEEDS_THE_MAPS {
            assert!(crate::project::CAPABILITIES.contains(&name), "{name} is exempt but is not a capability");
        }
        assert!(crate::project::CAPABILITIES.iter().any(|c| c.starts_with("layout-")), "no layout capability is read");
        let wrong: Vec<_> = crate::project::CAPABILITIES
            .iter()
            .filter(|c| c.starts_with("layout-"))
            .filter(|c| imported.contains(*c) == exempt(c))
            .collect();
        assert!(wrong.is_empty(), "no layout fixture asks for these, or an exempt one is asked for: {wrong:?}");
        // A layout named, or read from a file with its own header (#2277), needs nothing.
        assert!(needs("report.existingTemplate", json!({"layout": "Layout"})).is_empty());
        assert!(needs("report.existingTemplate", json!({"path": "regions.rgislayout"})).is_empty());
    }

    /// An inline graph is read as the run reads it: only an object with `nodes`, only nodes of kind
    /// `tool` with an object for `params`; one it can't read it drops, not the rest.
    #[test]
    fn an_inline_graph_is_read_as_the_run_reads_it() {
        let h3 = json!({"system": "H3"});
        let node = |extra: Value| {
            let mut n = json!({"id": "n", "kind": "tool", "tool": "a5Grid", "params": h3});
            for (k, v) in extra.as_object().into_iter().flatten() {
                n[k] = v.clone();
            }
            n
        };
        let none = |run: Value, why: &str| {
            assert!(saved_requires_of_inline_graph(&run).iter().all(Option::is_none), "{why}");
        };
        let needs = |run: Value, why: &str| {
            assert!(saved_requires_of_inline_graph(&run).iter().all(|r| r == &Some(json!(["dggs-system"]))), "{why}");
        };
        let graph = |nodes: Vec<Value>| json!({"graph": {"nodes": nodes}});
        none(json!({"graph": graph(vec![node(json!({}))]).get("graph").map(Value::to_string)}), "a graph as text is refused by the run");
        none(json!({"graph": null, "name": "Saved"}), "no graph: the named model is read as a saved model");
        none(json!({"graph": []}), "not an object");
        none(json!({"graph": {"nodes": "text"}}), "nodes not a list");
        none(graph(vec![node(json!({"kind": null}))]), "no kind");
        none(graph(vec![node(json!({"kind": "input"}))]), "an input node runs no tool");
        none(graph(vec![node(json!({"kind": "output"}))]), "an output node runs no tool");
        none(graph(vec![node(json!({"kind": "Tool"}))]), "kind is lowercase");
        none(graph(vec![node(json!({"tool": 5}))]), "tool not text");
        none(graph(vec![node(json!({"params": h3.to_string()}))]), "params as text are dropped");
        none(graph(vec![node(json!({"params": [h3]}))]), "params as a list are dropped");
        none(graph(vec![node(json!({"params": null}))]), "no params");
        none(graph(vec![node(json!({"tool": "buffer"}))]), "another tool");
        needs(graph(vec![node(json!({}))]), "the plain case");
        needs(graph(vec![json!(5), json!({"id": 3}), json!(null), node(json!({}))]), "the run drops a node it can't read, not the rest");
        needs(graph(vec![node(json!({"tool": "A5 Grid"}))]), "a tool by its former name");
        needs(json!({"graph": {"nodes": [node(json!({}))], "edges": "junk"}}), "edges are not read");
    }

    /// A graph past the run's limits is refused there, so needs nothing; one no bigger is read to
    /// its last node. Nested and cyclic graphs are read one level, without recursion.
    #[test]
    fn a_hostile_inline_graph_is_read_without_panic_or_hang() {
        use crate::model::{MAX_EDGES, MAX_NODES};
        let junk = || json!({"id": "j", "kind": "tool", "tool": "buffer", "params": {}});
        let h3 = || json!({"id": "h", "kind": "tool", "tool": "a5Grid", "params": {"system": "H3"}});
        let nodes_with_last = |count: usize, last: Value| {
            let mut nodes = vec![junk(); count - 1];
            nodes.push(last);
            json!({"graph": {"nodes": nodes}})
        };
        let all = |run: Value, expected: Option<Value>, why: &str| {
            for (index, saved) in saved_requires_of_inline_graph(&run).into_iter().enumerate() {
                assert_eq!(saved, expected, "{why} (container {index})");
            }
        };
        // A notebook cell is cut at `MAX_SOURCE` on load: the task and history containers cover the oversized graphs.
        all(nodes_with_last(MAX_NODES, h3()), Some(json!(["dggs-system"])), "as many nodes as a run takes, the last one needing it");
        all(nodes_with_last(MAX_NODES + 1, h3()), None, "one more is refused");
        // Ten times as many: each is saved and read whole in four containers, so a hundred thousand
        // took most of the time.
        all(nodes_with_last(10 * MAX_NODES, h3()), None, "far more is refused");
        let mut edges = nodes_with_last(2, h3());
        edges["graph"]["edges"] = json!(vec![json!({"from": "j", "to": "h", "toPort": "input"}); MAX_EDGES + 1]);
        all(edges, None, "more connections than a run takes");
        // A node that is itself a `model.run`, nested 24 levels deep.
        let mut nested = graph_of_one_tool("a5Grid", json!({"system": "H3"}));
        for _ in 0..24 {
            nested = json!({"graph": {"nodes": [{"id": "m", "kind": "tool", "tool": "model.run", "params": nested}]}});
        }
        all(nested, None, "a node is a tool, not a model run: nothing inside it is read");
        // A node that is a script holding a graph holding a script, as deep as its escaping allows.
        let mut cycle = graph_of_one_tool("a5Grid", json!({"system": "H3"}));
        for _ in 0..12 {
            let script = format!("model.run {cycle}");
            cycle = json!({"graph": {"nodes": [{"id": "s", "kind": "tool", "tool": "script.run", "params": {"script": script}}]}});
        }
        all(cycle, None, "a script node is not read into");
        // A script of as many graph lines as a script takes, the last one needing it: every line is
        // read. One line more puts that one past what a script takes, so it isn't read.
        let line = format!("model.run {}", graph_of_one_tool("buffer", json!({})));
        let last = format!("model.run {}", graph_of_one_tool("a5Grid", json!({"system": "H3"})));
        let saved = |lines: usize| {
            let mut script = vec![line.clone(); lines - 1];
            script.push(last.clone());
            let mut document = serde_json::to_value(Project::default()).unwrap();
            let params = json!({"script": script.join("\n")});
            document["tasks"] = json!([{"name": "T", "steps": [{"title": "Run", "command": "script.run", "params": params}]}]);
            let project = Project::from_json(&document.to_string()).unwrap();
            serde_json::to_value(&project).unwrap().get("requires").cloned()
        };
        assert_eq!(saved(crate::cmd::workflows::MAX_SCRIPT_LINES), Some(json!(["dggs-system"])));
        assert_eq!(saved(crate::cmd::workflows::MAX_SCRIPT_LINES + 1), None);
    }

    /// All replayable project containers require non-default options only when requested.
    /// Selection of executable notebook cells follows the notebook runner's language boundary.
    #[test]
    fn tabulate_capabilities_follow_saved_executables() {
        let empty_zones = Project::from_json(include_str!("../../../schema/fixtures/tabulate_intersection_empty_zones.rgis")).unwrap();
        assert_eq!(empty_zones.models[0].steps[0].params["includeEmptyZones"], true);
        assert_eq!(serde_json::to_value(&empty_zones).unwrap()["requires"], json!(["tabulate-intersection-empty-zones"]));

        let mut fixture = Project::from_json(include_str!("../../../schema/fixtures/tabulate_intersection_unit.rgis")).unwrap();
        assert_eq!(fixture.models[0].steps[0].params["areaUnit"], "ac");
        assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["tabulate-intersection-unit"]));
        fixture.models.clear();
        let base = serde_json::to_value(&fixture).unwrap();
        for (option, expected) in [
            (json!({}), vec![]),
            (json!({"areaUnit":""}), vec![]),
            (json!({"areaUnit":" \t\n "}), vec![]),
            (json!({"areaUnit":"km2"}), vec![]),
            (json!({"areaUnit":" KM2 "}), vec![]),
            (json!({"areaUnit":"ac"}), vec!["tabulate-intersection-unit"]),
            (json!({"includeEmptyZones":false}), vec![]),
            (json!({"includeEmptyZones":" TRUE "}), vec!["tabulate-intersection-empty-zones"]),
            (json!({"areaUnit":"ac", "includeEmptyZones":true}), vec!["tabulate-intersection-unit", "tabulate-intersection-empty-zones"]),
        ] {
            let mut params = option;
            params["zones"] = json!("Zones");
            params["classes"] = json!("Classes");
            let run = json!({"tool":"tabulateIntersection", "params": params});
            let script = format!("# Tabulate\ngp.run= {run}");
            for (field, value) in [
                ("models", json!([{"name":"Steps", "steps":[{"tool":"tabulateIntersection", "params":params}]}])),
                (
                    "models",
                    json!([{"name":"Graph", "graph":{"nodes":[{"id":"t", "kind":"tool", "tool":"tabulateIntersection", "params":params}]}}]),
                ),
                ("tasks", json!([{"name":"Task", "steps":[{"title":"Tabulate", "command":"gp.run", "params":run}]}])),
                (
                    "tasks",
                    json!([{"name":"Alias", "steps":[{"title":"Tabulate", "command":"gp.run", "params":{"tool":"Tabulate Intersection", "params":params}}]}]),
                ),
                (
                    "tasks",
                    json!([{"name":"Batch", "steps":[{"title":"Tabulate", "command":"gp.batch", "params":{"tool":"tabulateIntersection", "inputs":["Zones"], "params":params}}]}]),
                ),
                ("tasks", json!([{"name":"Script", "steps":[{"title":"Tabulate", "command":"script.run", "params":{"script":script}}]}])),
                ("notebooks", json!([{"name":"Notebook", "cells":[{"kind":"code", "source":script}]}])),
                (
                    "gp_history",
                    json!([{"tool":"Tabulate Intersection", "id":"tabulateIntersection", "params":params, "ok":true, "messages":[], "millis":0}]),
                ),
                ("gp_history", json!([{"tool":"Tabulate Intersection", "params":params, "ok":true, "messages":[], "millis":0}])),
                (
                    "gp_history",
                    json!([{"tool":"Tabulate Intersection", "params":{}, "command":["gp.run",run], "ok":true, "messages":[], "millis":0}]),
                ),
                (
                    "tasks",
                    json!([{"name":"Envelope", "steps":[{"title":"Tabulate", "command":"gp.run", "params":{"tool":"tabulateIntersection", "params":params.to_string()}}]}]),
                ),
            ] {
                let mut document = base.clone();
                document[field] = value;
                let project = Project::from_json(&document.to_string()).unwrap();
                let saved = serde_json::to_value(&project).unwrap();
                if expected.is_empty() {
                    assert!(saved.get("requires").is_none(), "{field} {params}");
                    assert_eq!(saved["format"], FORMAT);
                } else {
                    assert_eq!(saved["requires"], json!(expected), "{field} {params}");
                    assert_eq!(saved["format"], 2);
                }
                assert_eq!(Project::from_json(&saved.to_string()).unwrap().required_capabilities(), project.required_capabilities());
            }
        }
        let mut document = base;
        let script = "gp.run {\"tool\":\"tabulateIntersection\",\"params\":{\"areaUnit\":\"ac\"}}";
        document["notebooks"] = json!([
            {"name":"Notes", "cells":[{"kind":"markdown", "source":script}]},
            {"name":"Foreign", "cells":[{"kind":"code", "source":script}], "jupyter":{"metadata":{"kernelspec":{"language":"python"}}}},
            {"name":"Comments", "cells":[{"kind":"code", "source":format!("# {script}\ngp.run {{invalid")}]}
        ]);
        let project = Project::from_json(&document.to_string()).unwrap();
        assert!(serde_json::to_value(&project).unwrap().get("requires").is_none());
        assert!(!command_uses_tabulate_unit("other", &json!({"areaUnit":"ac"})));
        assert!(!command_uses_tabulate_unit("tabulateIntersection", &json!({"areaUnit":null})));
    }

    /// Every saved executable container protects percent slope, while default/explicit degrees
    /// and non-executable notebook text stay readable without the capability.
    #[test]
    fn slope_percent_capability_follows_saved_executables() {
        let mut fixture = Project::from_json(include_str!("../../../schema/fixtures/slope_percent.rgis")).unwrap();
        assert_eq!(fixture.models[0].steps[0].params["steps"][0]["units"], "percent");
        assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["slope-percent"]));
        fixture.models.clear();
        let base = serde_json::to_value(&fixture).unwrap();
        for units in [None, Some("degrees"), Some("percent")] {
            let mut slope = json!({"function": "slope", "layer": "DEM"});
            if let Some(units) = units {
                slope["units"] = json!(units);
            }
            for (id, params) in [("raster.function", slope.clone()), ("raster.functionChain", json!({"layer": "DEM", "steps": [slope]}))] {
                let script = format!("# Slope\n{id}= {params}");
                for (field, value) in [
                    ("models", json!([{"name": "Steps", "steps": [{"tool": id, "params": params}]}])),
                    ("models", json!([{"name": "Graph", "graph": {"nodes": [{"id": "s", "kind": "tool", "tool": id, "params": params}]}}])),
                    ("tasks", json!([{"name": "Task", "steps": [{"title": "Slope", "command": id, "params": params}]}])),
                    (
                        "tasks",
                        json!([{"name": "Script", "steps": [{"title": "Slope", "command": "script.run", "params": {"script": script}}]}]),
                    ),
                    ("notebooks", json!([{"name": "Notebook", "cells": [{"kind": "code", "source": script}]}])),
                    (
                        "gp_history",
                        json!([{"tool": "Slope", "params": {}, "command": [id, params], "ok": true, "messages": [], "millis": 0}]),
                    ),
                ] {
                    let mut document = base.clone();
                    document[field] = value;
                    let project = Project::from_json(&document.to_string()).unwrap();
                    let saved = serde_json::to_value(&project).unwrap();
                    if units == Some("percent") {
                        assert_eq!(saved["requires"], json!(["slope-percent"]), "{id} {field}");
                    } else {
                        assert!(saved.get("requires").is_none(), "{id} {field} {units:?}");
                    }
                }
            }
        }
        let mut document = base;
        let script = "raster.function {\"function\":\"slope\",\"units\":\"percent\"}";
        document["notebooks"] = json!([
            {"name": "Notes", "cells": [{"kind": "markdown", "source": script}]},
            {"name": "Foreign", "cells": [{"kind": "code", "source": script}],
             "jupyter": {"metadata": {"kernelspec": {"language": "python"}}}}
        ]);
        let project = Project::from_json(&document.to_string()).unwrap();
        assert!(serde_json::to_value(&project).unwrap().get("requires").is_none());
    }

    /// Every saved executable container protects ground-method terrain steps, while default/explicit
    /// planar and non-executable notebook text stay readable without the capability.
    #[test]
    fn terrain_method_capability_follows_saved_executables() {
        let mut fixture = Project::from_json(include_str!("../../../schema/fixtures/terrain_method.rgis")).unwrap();
        assert_eq!(fixture.models[0].steps[0].params["steps"][0]["method"], "ground");
        assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["terrain-method"]));
        fixture.models.clear();
        let base = serde_json::to_value(&fixture).unwrap();
        for method in [None, Some("planar"), Some("ground")] {
            let mut step = json!({"function": "slope", "layer": "DEM"});
            if let Some(method) = method {
                step["method"] = json!(method);
            }
            for (id, params) in [("raster.function", step.clone()), ("raster.functionChain", json!({"layer": "DEM", "steps": [step]}))] {
                let script = format!("# Slope\n{id}= {params}");
                for (field, value) in [
                    ("models", json!([{"name": "Steps", "steps": [{"tool": id, "params": params}]}])),
                    ("models", json!([{"name": "Graph", "graph": {"nodes": [{"id": "s", "kind": "tool", "tool": id, "params": params}]}}])),
                    ("tasks", json!([{"name": "Task", "steps": [{"title": "Slope", "command": id, "params": params}]}])),
                    (
                        "tasks",
                        json!([{"name": "Script", "steps": [{"title": "Slope", "command": "script.run", "params": {"script": script}}]}]),
                    ),
                    ("notebooks", json!([{"name": "Notebook", "cells": [{"kind": "code", "source": script}]}])),
                    (
                        "gp_history",
                        json!([{"tool": "Slope", "params": {}, "command": [id, params], "ok": true, "messages": [], "millis": 0}]),
                    ),
                ] {
                    let mut document = base.clone();
                    document[field] = value;
                    let project = Project::from_json(&document.to_string()).unwrap();
                    let saved = serde_json::to_value(&project).unwrap();
                    if method == Some("ground") {
                        assert_eq!(saved["requires"], json!(["terrain-method"]), "{id} {field}");
                    } else {
                        assert!(saved.get("requires").is_none(), "{id} {field} {method:?}");
                    }
                }
            }
        }
        let mut document = base;
        let script = "raster.function {\"function\":\"hillshade\",\"method\":\"ground\"}";
        document["notebooks"] = json!([
            {"name": "Notes", "cells": [{"kind": "markdown", "source": script}]},
            {"name": "Foreign", "cells": [{"kind": "code", "source": script}],
             "jupyter": {"metadata": {"kernelspec": {"language": "python"}}}}
        ]);
        let project = Project::from_json(&document.to_string()).unwrap();
        assert!(serde_json::to_value(&project).unwrap().get("requires").is_none());
    }

    /// Every saved executable container protects `computeEdges: false` terrain steps, while
    /// default/explicit edge computation, non-terrain steps carrying the key and non-executable
    /// notebook text stay readable without the capability.
    #[test]
    fn terrain_edges_capability_follows_saved_executables() {
        let mut fixture = Project::from_json(include_str!("../../../schema/fixtures/terrain_edges.rgis")).unwrap();
        assert_eq!(fixture.models[0].steps[0].params["computeEdges"], false);
        assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["terrain-edges"]));
        fixture.models.clear();
        let base = serde_json::to_value(&fixture).unwrap();
        for function in ["slope", "aspect", "hillshade"] {
            for edges in [
                None,
                Some(json!(true)),
                Some(json!(null)),
                Some(json!(2)),
                Some(json!(false)),
                Some(json!("false")),
                Some(json!("maybe")),
                Some(json!("auto")),
            ] {
                let mut step = json!({"function": function, "layer": "DEM"});
                if let Some(edges) = &edges {
                    step["computeEdges"] = edges.clone();
                }
                for (id, params) in [("raster.function", step.clone()), ("raster.functionChain", json!({"layer": "DEM", "steps": [step]}))]
                {
                    let script = format!("# Terrain\n{id}= {params}");
                    for (field, value) in [
                        ("models", json!([{"name": "Steps", "steps": [{"tool": id, "params": params}]}])),
                        (
                            "models",
                            json!([{"name": "Graph", "graph": {"nodes": [{"id": "s", "kind": "tool", "tool": id, "params": params}]}}]),
                        ),
                        ("tasks", json!([{"name": "Task", "steps": [{"title": "Terrain", "command": id, "params": params}]}])),
                        (
                            "tasks",
                            json!([{"name": "Script", "steps": [{"title": "Terrain", "command": "script.run", "params": {"script": script}}]}]),
                        ),
                        ("notebooks", json!([{"name": "Notebook", "cells": [{"kind": "code", "source": script}]}])),
                        (
                            "gp_history",
                            json!([{"tool": "Terrain", "params": {}, "command": [id, params], "ok": true, "messages": [], "millis": 0}]),
                        ),
                    ] {
                        let mut document = base.clone();
                        document[field] = value;
                        let project = Project::from_json(&document.to_string()).unwrap();
                        let saved = serde_json::to_value(&project).unwrap();
                        let off = edges
                            .as_ref()
                            .is_some_and(|e| *e == json!(false) || *e == json!("false") || *e == json!("maybe") || *e == json!("auto"));
                        if off {
                            assert_eq!(saved["requires"], json!(["terrain-edges"]), "{function} {id} {field}");
                        } else {
                            assert!(saved.get("requires").is_none(), "{function} {id} {field} {edges:?}");
                        }
                    }
                }
            }
        }
        // A non-terrain step carrying the key changes nothing an older reader would compute.
        let step = json!({"function": "threshold", "layer": "DEM", "computeEdges": false});
        let mut document = base.clone();
        document["models"] = json!([{"name": "Steps", "steps": [{"tool": "raster.function", "params": step}]}]);
        let project = Project::from_json(&document.to_string()).unwrap();
        assert!(serde_json::to_value(&project).unwrap().get("requires").is_none());
        let mut document = base;
        let script = "raster.function {\"function\":\"hillshade\",\"computeEdges\":false}";
        document["notebooks"] = json!([
            {"name": "Notes", "cells": [{"kind": "markdown", "source": script}]},
            {"name": "Foreign", "cells": [{"kind": "code", "source": script}],
             "jupyter": {"metadata": {"kernelspec": {"language": "python"}}}}
        ]);
        let project = Project::from_json(&document.to_string()).unwrap();
        assert!(serde_json::to_value(&project).unwrap().get("requires").is_none());
    }

    /// A saved import of a layout requires shadows only where the read keeps one, on a rectangle
    /// or an ellipse: one on a text is dropped. An ellipse's asks for its own capability too, which
    /// a rectangle's doesn't (#3458).
    #[test]
    fn an_imported_shadow_is_required_only_on_a_kind_that_keeps_it() {
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_element_shadow.rgis")).unwrap();
        let layout = serde_json::to_value(&fixture.layouts[0]).unwrap();
        let only = |kind: Value| {
            let mut l = layout.clone();
            l["elements"] = json!([{"id": 1, "name": "E", "x": 10, "y": 10, "w": 40, "h": 10, "kind": kind, "shadow": {}}]);
            assert!(serde_json::from_value::<rustgis_map::layout::Layout>(l.clone()).is_ok(), "a layout that reads: {l}");
            l
        };
        let shape = json!({"fill": [255, 255, 255, 255], "outline": [0, 0, 0, 255], "width": 0.5});
        let cases = [
            (layout.clone(), true, true),
            (only(json!({"Rectangle": shape})), true, false),
            (only(json!({"Ellipse": shape})), true, true),
            (only(json!({"Text": {"text": "T", "size": 12, "color": [0, 0, 0, 255]}})), false, false),
        ];
        for (layout, any, ellipse) in cases {
            let text = json!({"text": layout.to_string()});
            let script = json!({"script": format!("layout.import= {text}")});
            for (capability, required) in [("layout-element-shadow", any), ("layout-ellipse-shadow", ellipse)] {
                assert_eq!(requires(capability, "layout.import", text.clone()), required, "{capability} {layout}");
                assert_eq!(requires(capability, "script.run", script.clone()), required, "{capability} {layout}");
            }
        }
        // Saved in a project, as where it is read.
        let mut project = fixture.clone();
        project.layouts[0].elements.retain(|e| !matches!(e.kind, rustgis_map::layout::ElementKind::Ellipse { .. }));
        let requires_of = |p: &Project| serde_json::to_value(p).unwrap()["requires"].clone();
        assert_eq!(requires_of(&project), json!(["layout-element-shadow"]));
        assert_eq!(requires_of(&fixture), json!(["layout-element-shadow", "layout-ellipse-shadow"]));
    }

    /// A saved import of a layout requires the shadows of map frames, pictures and texts where the
    /// read keeps them: on a text with a background, not on one without; a rectangle's or an
    /// ellipse's needs no more than before (#3458). Saved in a project, the fixture's frame, picture
    /// and text require it.
    #[test]
    fn an_imported_frame_picture_or_text_shadow_is_required_where_it_is_kept() {
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_frame_picture_text_shadow.rgis")).unwrap();
        let layout = serde_json::to_value(&fixture.layouts[0]).unwrap();
        let only = |element: Value| {
            let mut l = layout.clone();
            l["elements"] = json!([element]);
            assert!(serde_json::from_value::<rustgis_map::layout::Layout>(l.clone()).is_ok(), "a layout that reads: {l}");
            l
        };
        let element = |kind: Value| json!({"id": 1, "name": "E", "x": 10, "y": 10, "w": 40, "h": 10, "kind": kind, "shadow": {}});
        let text = json!({"Text": {"text": "T", "size": 12, "color": [0, 0, 0, 255]}});
        let mut boxed = element(text.clone());
        boxed["background"] = json!({"fill": [255, 255, 255, 255]});
        let cases = [
            (layout.clone(), true),
            (only(boxed), true),
            (only(element(text)), false),
            (only(element(json!({"Picture": {"image": ""}}))), true),
            (only(element(json!({"Rectangle": {"fill": [255, 255, 255, 255], "outline": [0, 0, 0, 255], "width": 0.5}}))), false),
        ];
        for (layout, required) in cases {
            let text = json!({"text": layout.to_string()});
            let script = json!({"script": format!("layout.import= {text}")});
            let capability = "layout-frame-picture-text-shadow";
            assert_eq!(requires(capability, "layout.import", text.clone()), required, "{layout}");
            assert_eq!(requires(capability, "script.run", script.clone()), required, "{layout}");
        }
        let requires_of = |p: &Project| serde_json::to_value(p).unwrap()["requires"].clone();
        let shadows = json!(["layout-element-background", "layout-element-shadow", "layout-frame-picture-text-shadow"]);
        assert_eq!(requires_of(&fixture), shadows);
        // Without them, only the text's background.
        let mut project = fixture.clone();
        for e in &mut project.layouts[0].elements {
            e.shadow = None;
        }
        assert_eq!(requires_of(&project), json!(["layout-element-background"]));
    }

    /// A layout element's background is required where it is saved, so an older reader refuses
    /// the project instead of opening it and saving it again without the background.
    #[test]
    fn element_background_capability_follows_saved_layouts() {
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_element_background.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-element-background"]));
        let reopened = Project::from_json(&saved.to_string()).unwrap();
        let backgrounds = |p: &Project| p.layouts[0].elements.iter().map(|e| e.background).collect::<Vec<_>>();
        assert_eq!(backgrounds(&reopened), backgrounds(&fixture));
        assert!(backgrounds(&fixture)[1].is_some_and(|b| b.padding == 1.5));
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            e.background = None;
        }
        assert!(serde_json::to_value(&clean).unwrap().get("requires").is_none());
        // A saved command that gives an element a background needs it too; one that takes it
        // away or sets none doesn't.
        let base = serde_json::to_value(&clean).unwrap();
        for (background, required) in
            [(Some(json!({"fill": "#FFFFFF"})), true), (Some(json!({})), true), (Some(Value::Null), false), (None, false)]
        {
            let mut params = json!({"element": 2, "x": 5});
            if let Some(b) = background {
                params["background"] = b;
            }
            let script = format!("# Panel\nlayout.update= {params}");
            for (field, value) in [
                ("tasks", json!([{"name": "Task", "steps": [{"title": "Panel", "command": "layout.update", "params": params}]}])),
                (
                    "tasks",
                    json!([{"name": "Script", "steps": [{"title": "Panel", "command": "script.run", "params": {"script": script}}]}]),
                ),
                ("notebooks", json!([{"name": "Notebook", "cells": [{"kind": "code", "source": script}]}])),
                (
                    "gp_history",
                    json!([{"tool": "Panel", "params": {}, "command": ["layout.addElement", params], "ok": true, "messages": [], "millis": 0}]),
                ),
            ] {
                let mut document = base.clone();
                document[field] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                if required {
                    assert_eq!(saved["requires"], json!(["layout-element-background"]), "{field} {params}");
                } else {
                    assert!(saved.get("requires").is_none(), "{field} {params}");
                }
            }
        }
        // Both a saved background and a saved command: listed once.
        let mut both = saved.clone();
        both["tasks"] = json!([{"name": "Task", "steps": [{"title": "Panel", "command": "layout.update", "params": {"element": 2, "background": {}}}]}]);
        let saved = serde_json::to_value(Project::from_json(&both.to_string()).unwrap()).unwrap();
        assert_eq!(saved["requires"], json!(["layout-element-background"]));
    }

    /// A legend's, colorbar's, table's or chart's ink is required where it is saved, so an older
    /// reader refuses the project instead of drawing them dark grey and saving them so (#2257).
    /// A saved command that sets one needs nothing: an older reader refuses its "color".
    #[test]
    fn element_ink_capability_follows_saved_layouts() {
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_element_ink.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-element-ink"]));
        let inks = |p: &Project| p.layouts[0].elements.iter().map(|e| e.kind.ink()).collect::<Vec<_>>();
        let reopened = Project::from_json(&saved.to_string()).unwrap();
        assert_eq!(inks(&reopened), inks(&fixture));
        assert_eq!(inks(&fixture).iter().filter(|i| i.is_some()).count(), 4, "{:?}", inks(&fixture));
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            if let Some(ink) = e.kind.ink_mut() {
                *ink = None;
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none(), "default inks need nothing");
        let mut document = base.clone();
        document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Ink", "command": "layout.update", "params": {"element": 2, "color": "#FFFFFF"}}]}]);
        assert!(serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap().get("requires").is_none());
        // A layout imported from its text keeps unknown keys out in an older reader, so a saved
        // import of one with an ink or a background needs them; one without, or from a path, doesn't.
        let layout = &saved["layouts"][0];
        let mut plain = layout.clone();
        for e in plain["elements"].as_array_mut().unwrap() {
            if let Some(kind) = e["kind"].as_object_mut().and_then(|k| k.values_mut().next()).and_then(Value::as_object_mut) {
                kind.remove("color");
            }
        }
        let mut boxed = plain.clone();
        boxed["elements"][1]["background"] = json!({"fill": [255, 255, 255, 255]});
        for (params, required) in [
            (json!({"text": layout.to_string()}), json!(["layout-element-ink"])),
            // The same key spelled with an escape is the same key.
            (json!({"text": layout.to_string().replace("\"color\"", "\"\\u0063olor\"")}), json!(["layout-element-ink"])),
            (json!({"text": boxed.to_string()}), json!(["layout-element-background"])),
            (json!({"text": plain.to_string()}), Value::Null),
            (json!({"path": "inks.rgislayout"}), Value::Null),
            (json!({"text": "not a layout"}), Value::Null),
        ] {
            let script = format!("layout.import= {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Import", "command": "layout.import", "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Import", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                assert_eq!(saved.get("requires").cloned().unwrap_or(Value::Null), required, "{params}");
            }
        }
    }

    /// A text that wraps to its box is required where it is saved (#2346), so an older reader
    /// refuses the project instead of drawing it on its own line breaks; so is a saved command
    /// that makes one wrap, which an older reader would run without it. Unwrapping needs nothing.
    #[test]
    fn element_wrap_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::ElementKind;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_element_wrap.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-element-wrap"]));
        let wrapped = |p: &Project| p.layouts[0].elements.iter().filter(|e| matches!(e.kind, ElementKind::Text { wrap: true, .. })).count();
        assert_eq!(wrapped(&Project::from_json(&saved.to_string()).unwrap()), 1);
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            if let ElementKind::Text { wrap, .. } = &mut e.kind {
                *wrap = false;
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none(), "unwrapped texts need nothing");
        assert!(!base["layouts"].to_string().contains("wrap"), "nor write it");
        let layout = &saved["layouts"][0];
        for (id, params, required) in [
            ("layout.addElement", json!({"kind": "text", "wrap": true}), true),
            ("layout.update", json!({"element": 2, "wrap": "on"}), true),
            ("layout.update", json!({"element": 2, "wrap": false}), false),
            ("layout.update", json!({"element": 2, "wrap": null}), false),
            ("layout.update", json!({"element": 2, "text": "wrap"}), false),
            ("layout.import", json!({"text": layout.to_string()}), true),
            ("layout.import", json!({"text": base["layouts"][0].to_string()}), false),
            ("layout.import", json!({"path": "notes.rgislayout"}), false),
        ] {
            let script = format!("{id}= {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Note", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Note", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let expected = if required { json!(["layout-element-wrap"]) } else { Value::Null };
                assert_eq!(saved.get("requires").cloned().unwrap_or(Value::Null), expected, "{id} {params}");
            }
        }
    }

    /// A chart grouped, ordered, cut or with an Other bar is required where it is saved, so an
    /// older reader refuses the project instead of drawing a bar per feature, the 20 largest; so
    /// is a saved command that makes one. Options at their defaults, or a group taken away, need
    /// nothing, nor are they written.
    #[test]
    fn chart_data_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::{CHART_BARS, ChartOrder, ElementKind};
        use rustgis_map::report::StatKind;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_chart_data.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-chart-data"]));
        let reread = Project::from_json(&saved.to_string()).unwrap();
        assert!(matches!(
            &reread.layouts[0].elements[1].kind,
            ElementKind::Chart { group: Some(g), statistic: StatKind::Mean, order: ChartOrder::Category, bars: 5, other: true, .. } if g == "region"
        ));
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            if let ElementKind::Chart { group, statistic, order, bars, other, .. } = &mut e.kind {
                (*group, *statistic, *order, *bars, *other) = (None, StatKind::default(), ChartOrder::default(), CHART_BARS, false);
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none(), "a plain chart needs nothing");
        for key in ["group", "statistic", "order", "bars", "other"] {
            assert!(!base["layouts"].to_string().contains(&format!("\"{key}\"")), "nor writes {key}");
        }
        let layout = &saved["layouts"][0];
        for (id, params, required) in [
            ("layout.addElement", json!({"kind": "chart", "group": "region"}), true),
            ("layout.update", json!({"element": 2, "statistic": "count"}), true),
            ("layout.update", json!({"element": 2, "order": "layer"}), true),
            ("layout.update", json!({"element": 2, "bars": 8}), true),
            ("layout.update", json!({"element": 2, "other": "on"}), true),
            ("layout.update", json!({"element": 2, "group": ""}), false),
            ("layout.update", json!({"element": 2, "statistic": "sum", "order": "descending", "bars": 20, "other": false}), false),
            ("layout.update", json!({"element": 2, "label": "name"}), true),
            ("layout.update", json!({"element": 2, "label": ""}), true),
            ("layout.addElement", json!({"kind": "chart", "label": "name"}), false),
            ("layout.import", json!({"text": layout.to_string()}), true),
            ("layout.import", json!({"text": base["layouts"][0].to_string()}), false),
            ("layout.import", json!({"path": "regions.rgislayout"}), false),
        ] {
            let script = format!("{id}= {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Chart", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Chart", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let expected = if required { json!(["layout-chart-data"]) } else { Value::Null };
                assert_eq!(saved.get("requires").cloned().unwrap_or(Value::Null), expected, "{id} {params}");
            }
        }
    }

    /// A chart drawn as columns, with its values, their decimals, its own title or none, a bar
    /// colour or labels against its bars is required where it is saved, so an older reader
    /// refuses the project instead of drawing it as bars running across in the default blue; so
    /// is a saved command that draws one so. Options at their defaults need nothing, nor are
    /// they written, and a legend's or colorbar's title or orientation needs nothing either.
    #[test]
    fn chart_look_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::{CHART_BARS, ChartOrder, ElementKind, Orientation, TextAlign};
        use rustgis_map::report::StatKind;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_chart_look.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-chart-data", "layout-chart-look"]));
        let reread = Project::from_json(&saved.to_string()).unwrap();
        assert!(matches!(
            &reread.layouts[0].elements[1].kind,
            ElementKind::Chart {
                orientation: Orientation::Vertical,
                values: true,
                decimals: Some(1),
                title: Some(t),
                bar_color: Some(c),
                label_align: TextAlign::Right,
                ..
            } if t == "Mean people by region" && c.hex() == "#C2185B"
        ));
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            if let ElementKind::Chart {
                group,
                statistic,
                order,
                bars,
                other,
                orientation,
                values,
                decimals,
                title,
                bar_color,
                label_align,
                ..
            } = &mut e.kind
            {
                (*group, *statistic, *order, *bars, *other) = (None, StatKind::default(), ChartOrder::default(), CHART_BARS, false);
                (*orientation, *values, *decimals, *title, *bar_color, *label_align) =
                    (Orientation::Horizontal, false, None, None, None, TextAlign::Left);
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none(), "a chart drawn as before needs nothing");
        for key in ["orientation", "values", "decimals", "title", "bar_color", "label_align"] {
            assert!(!base["layouts"].to_string().contains(&format!("\"{key}\"")), "nor writes {key}");
        }
        let mut document = base.clone();
        document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Chart", "command": "layout.import", "params": {"text": saved["layouts"][0].to_string()}}]}]);
        let imported = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
        assert_eq!(imported["requires"], json!(["layout-chart-data", "layout-chart-look"]));
        for (id, params, required) in [
            ("layout.addElement", json!({"kind": "chart", "orientation": "vertical"}), true),
            ("layout.addElement", json!({"kind": "chart", "orientation": "horizontal"}), false),
            ("layout.addElement", json!({"kind": "chart", "title": ""}), true),
            ("layout.addElement", json!({"kind": "chart", "values": true}), true),
            ("layout.addElement", json!({"kind": "chart", "decimals": "auto"}), false),
            ("layout.addElement", json!({"kind": "colorbar", "orientation": "vertical", "title": "Height"}), false),
            ("layout.addElement", json!({"kind": "legend", "title": "Key"}), false),
            ("layout.update", json!({"element": 2, "decimals": 0}), true),
            ("layout.update", json!({"element": 2, "barColor": "#C2185B"}), true),
            ("layout.update", json!({"element": 2, "labelAlign": "right"}), true),
            ("layout.update", json!({"element": 2, "labelAlign": "left", "values": false, "barColor": null}), false),
            ("layout.update", json!({"element": 2, "title": "Key"}), false),
            ("layout.import", json!({"text": base["layouts"][0].to_string()}), false),
        ] {
            let script = format!("{id}= {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Chart", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Chart", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                // An update's decimals may be a scale bar's too, which it can't tell apart.
                let bar_too = id == "layout.update" && params.get("decimals").is_some_and(Value::is_u64);
                let expected = match (required, bar_too) {
                    (true, true) => json!(["layout-chart-look", "layout-scale-bar-details"]),
                    (true, false) => json!(["layout-chart-look"]),
                    _ => Value::Null,
                };
                assert_eq!(saved.get("requires").cloned().unwrap_or(Value::Null), expected, "{id} {params}");
            }
        }
    }

    /// A chart coloured by its layer's classes (#2487 part 3) is required where it is saved, so an
    /// older reader refuses the project instead of drawing every bar in the chart's colour; so is
    /// a saved command that colours one. `false` needs nothing, nor is it written.
    #[test]
    fn chart_classes_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::ElementKind;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_chart_classes.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-chart-classes"]));
        let reread = Project::from_json(&saved.to_string()).unwrap();
        assert!(matches!(&reread.layouts[0].elements[1].kind, ElementKind::Chart { classes: true, .. }));
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            if let ElementKind::Chart { classes, .. } = &mut e.kind {
                *classes = false;
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none(), "a chart in one colour needs nothing");
        assert!(!base["layouts"].to_string().contains("\"classes\""), "nor writes classes");
        let mut document = base.clone();
        document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Chart", "command": "layout.import", "params": {"text": saved["layouts"][0].to_string()}}]}]);
        let imported = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
        assert_eq!(imported["requires"], json!(["layout-chart-classes"]));
        for (id, params, required) in [
            ("layout.addElement", json!({"kind": "chart", "classes": true}), true),
            ("layout.addElement", json!({"kind": "chart", "classes": false}), false),
            ("layout.addElement", json!({"kind": "legend", "classes": true}), false),
            ("layout.update", json!({"element": 2, "classes": true}), true),
            ("layout.update", json!({"element": 2, "classes": false}), false),
            ("layout.import", json!({"text": base["layouts"][0].to_string()}), false),
        ] {
            let script = format!("{id}= {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Chart", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Chart", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let expected = if required { json!(["layout-chart-classes"]) } else { Value::Null };
                assert_eq!(saved.get("requires").cloned().unwrap_or(Value::Null), expected, "{id} {params}");
            }
        }
    }

    /// A chart stacked by a second field (#2487 part 3b) is required where it is saved, so an older
    /// reader refuses the project instead of drawing each bar whole; so is a saved command that
    /// stacks one. `""` needs nothing, nor is a chart without a stack field written with one.
    #[test]
    fn chart_stack_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::ElementKind;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_chart_stack.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-chart-data", "layout-chart-stack"]));
        let reread = Project::from_json(&saved.to_string()).unwrap();
        assert_eq!(reread.layouts[0].elements[1].kind.chart_stack(), Some("kind"));
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            if let ElementKind::Chart { group, stack, .. } = &mut e.kind {
                (*group, *stack) = (None, None);
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none(), "a chart with whole bars needs nothing");
        assert!(!base["layouts"].to_string().contains("\"stack\""), "nor writes stack");
        let mut document = base.clone();
        document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Chart", "command": "layout.import", "params": {"text": saved["layouts"][0].to_string()}}]}]);
        let imported = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
        assert_eq!(imported["requires"], json!(["layout-chart-data", "layout-chart-stack"]));
        for (id, params, required) in [
            ("layout.addElement", json!({"kind": "chart", "stack": "kind"}), true),
            ("layout.addElement", json!({"kind": "chart", "stack": ""}), false),
            ("layout.addElement", json!({"kind": "legend", "stack": "kind"}), false),
            ("layout.update", json!({"element": 2, "stack": "kind"}), true),
            ("layout.update", json!({"element": 2, "stack": ""}), false),
            ("layout.update", json!({"element": 2, "stack": null}), false),
            ("layout.import", json!({"text": base["layouts"][0].to_string()}), false),
        ] {
            let script = format!("{id}= {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Chart", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Chart", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let expected = if required { json!(["layout-chart-stack"]) } else { Value::Null };
                assert_eq!(saved.get("requires").cloned().unwrap_or(Value::Null), expected, "{id} {params}");
            }
        }
    }

    /// A legend with a fit, its layer names off or more than three columns is required where it is
    /// saved, so an older reader refuses the project instead of drawing it as set by hand, named and
    /// in three columns, and saving it again without them; so is a saved command that sets one. The
    /// defaults, null, a scale bar's fit and values read as them need nothing.
    #[test]
    fn legend_fit_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::{ElementKind, LayerNames, LegendFit};
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_legend_fit.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-legend-fit"]));
        let reread = Project::from_json(&saved.to_string()).unwrap();
        assert!(reread.layouts[0].elements[1].kind.legend_uses_fit());
        // Each of the three on its own is required.
        for one in 0..3 {
            let mut alone = fixture.clone();
            if let ElementKind::Legend { fit, show_layer_names, columns, .. } = &mut alone.layouts[0].elements[1].kind {
                (*fit, *show_layer_names, *columns) = [
                    (LegendFit::AdjustSize, LayerNames::Shown, 3),
                    (LegendFit::Manual, LayerNames::Hidden, 1),
                    (LegendFit::Manual, LayerNames::Shown, 4),
                ][one];
            }
            assert_eq!(serde_json::to_value(&alone).unwrap()["requires"], json!(["layout-legend-fit"]), "{one}");
        }
        let mut clean = fixture;
        if let ElementKind::Legend { fit, show_layer_names, columns, .. } = &mut clean.layouts[0].elements[1].kind {
            (*fit, *show_layer_names, *columns) = (LegendFit::Manual, LayerNames::Shown, 3);
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none(), "a manual, named legend in three columns needs nothing");
        for key in ["\"fit\"", "show_layer_names"] {
            assert!(!base["layouts"].to_string().contains(key), "nor writes {key}");
        }
        // A fit name it doesn't know and layer names that aren't true or false read as the defaults.
        let mut damaged = base["layouts"][0].clone();
        damaged["elements"][1]["kind"]["Legend"]["fit"] = json!("adjustFrame");
        damaged["elements"][1]["kind"]["Legend"]["show_layer_names"] = json!("no");
        let data = |text: &str| {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD.encode(text)
        };
        for (id, params, required) in [
            ("layout.addElement", json!({"kind": "legend", "fit": "adjustSize"}), true),
            ("layout.addElement", json!({"kind": "legend", "showLayerNames": false, "fit": "shrink"}), true),
            ("layout.update", json!({"element": 2, "fit": "AdjustColumns"}), true),
            ("layout.update", json!({"element": 2, "fit": " adjustColumnsAndSize "}), true),
            ("layout.update", json!({"element": 2, "showLayerNames": false}), true),
            ("layout.update", json!({"element": 2, "columns": 4}), true),
            ("layout.update", json!({"element": 2, "columns": 6, "fit": "adjustWidth"}), true),
            ("layout.update", json!({"element": 2, "columns": 3}), false),
            ("layout.update", json!({"element": 2, "fit": "manual", "showLayerNames": true}), false),
            ("layout.update", json!({"element": 2, "fit": "adjustWidth"}), false),
            ("layout.update", json!({"element": 2, "fit": "adjustFrame", "columns": 9}), false),
            ("layout.update", json!({"element": 2, "showLayerNames": "false", "columns": 4.5}), false),
            ("layout.update", json!({"element": 2, "fit": null, "showLayerNames": null, "columns": null}), false),
            ("layout.import", json!({"text": saved["layouts"][0].to_string()}), true),
            ("layout.import", json!({"text": base["layouts"][0].to_string()}), false),
            ("layout.import", json!({"text": damaged.to_string()}), false),
            ("layout.import", json!({"path": "legends.rgislayout"}), false),
            // A report section's template is a layout file read as `layout.import` reads it.
            ("report.existingTemplate", json!({"text": saved["layouts"][0].to_string()}), true),
            ("report.existingTemplate", json!({"text": base["layouts"][0].to_string()}), false),
            // It reads `data` (base64) before `text`.
            ("report.existingTemplate", json!({"data": data(&saved["layouts"][0].to_string())}), true),
            ("report.existingTemplate", json!({"data": data(&base["layouts"][0].to_string())}), false),
            ("report.existingTemplate", json!({"data": "not base64"}), false),
            (
                "report.existingTemplate",
                json!({"data": data(&saved["layouts"][0].to_string()), "text": base["layouts"][0].to_string()}),
                true,
            ),
            (
                "report.existingTemplate",
                json!({"data": data(&base["layouts"][0].to_string()), "text": saved["layouts"][0].to_string()}),
                false,
            ),
        ] {
            // A scale bar's fit name is its details' to require, not this.
            let bar = params.get("fit") == Some(&json!("adjustWidth"));
            let script = format!("{id}= {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Legend", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Legend", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let requires = saved.get("requires").and_then(Value::as_array).cloned().unwrap_or_default();
                assert_eq!(requires.contains(&json!("layout-legend-fit")), required, "{id} {params}");
                let others: Vec<&Value> = requires.iter().filter(|r| *r != "layout-legend-fit").collect();
                let expected: Vec<Value> = if bar { vec![json!("layout-scale-bar-details")] } else { vec![] };
                assert_eq!(others, expected.iter().collect::<Vec<_>>(), "{id} {params}: {requires:?}");
            }
        }
    }

    /// A picture that keeps its file requires the capability in a project and a layout file; a saved
    /// `layout.update` giving a picture an image or a path does, an `addElement` doesn't, and a
    /// `layout.import`, `report.existingTemplate` or script line does when its layout keeps one.
    #[test]
    fn picture_source_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::ElementKind;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_picture_source.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-picture-source"]));
        let reread = Project::from_json(&saved.to_string()).unwrap();
        let sources: Vec<Option<&str>> = reread.layouts.iter().map(|l| l.elements[0].kind.picture_source()).collect();
        assert_eq!(sources, [Some("/data/logos/north.png"), Some("/data/logos/inset.png")]);
        assert_eq!(
            layout_file_within(&fixture.layouts[1], &fixture.maps, Output::UNLIMITED)
                .map(|b| String::from_utf8_lossy(&b).contains("layout-picture-source")),
            Ok(true)
        );
        // Each picture's file on its own is required.
        for one in 0..2 {
            let mut alone = fixture.clone();
            alone.layouts.remove(1 - one);
            assert_eq!(serde_json::to_value(&alone).unwrap()["requires"], json!(["layout-picture-source"]), "{one}");
        }
        let mut clean = fixture;
        for l in &mut clean.layouts {
            if let ElementKind::Picture { source, .. } = &mut l.elements[0].kind {
                *source = None;
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none(), "pictures without a file need nothing: {base}");
        let layout_text = saved["layouts"][0].to_string();
        let mut junk = saved["layouts"][0].clone();
        junk["elements"][0]["kind"]["Picture"]["source"] = json!("https://user:secret@example.invalid/a.png");
        let script = "layout.update {\"element\": 1, \"path\": \"a.png\"}";
        for (id, params, required) in [
            ("layout.update", json!({"element": 1, "path": "/data/logos/north.png"}), true),
            ("layout.update", json!({"element": 1, "image": "iVBORw0KGgo="}), true),
            // Refused by the command, which changes nothing: an over-count, never a missing one.
            ("layout.update", json!({"element": 1, "path": 5}), true),
            ("layout.update", json!({"element": 1, "path": null, "image": null}), false),
            ("layout.update", json!({"element": 1, "x": 5}), false),
            ("layout.addElement", json!({"kind": "picture", "path": "/data/logos/north.png"}), false),
            ("layout.addElement", json!({"kind": "picture", "image": "iVBORw0KGgo="}), false),
            ("layout.import", json!({"text": layout_text}), true),
            ("layout.import", json!({"text": junk.to_string()}), false),
            ("layout.import", json!({"text": base["layouts"][0].to_string()}), false),
            ("layout.import", json!({"path": "pictures.rgislayout"}), false),
            ("report.existingTemplate", json!({"report": "R", "text": layout_text}), true),
            ("report.existingTemplate", json!({"report": "R", "text": junk.to_string()}), false),
            ("script.run", json!({"script": script}), true),
            ("script.run", json!({"script": "layout.update {\"element\": 1, \"x\": 5}"}), false),
        ] {
            let mut steps = vec![json!([{"name": "Task", "steps": [{"title": "Picture", "command": id, "params": params}]}])];
            // A script holds no script.run line.
            if id != "script.run" {
                let line = format!("{id} {params}");
                steps.push(
                    json!([{"name": "Script", "steps": [{"title": "Picture", "command": "script.run", "params": {"script": line}}]}]),
                );
            }
            for value in steps {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let requires = saved.get("requires").and_then(Value::as_array).cloned().unwrap_or_default();
                let expected: Vec<Value> = if required { vec![json!("layout-picture-source")] } else { vec![] };
                assert_eq!(requires, expected, "{id} {params}");
            }
        }
    }

    /// A justified text is required where it is saved (#5198), so an older reader refuses the
    /// project instead of drawing its lines unspread and saving it again without it; so is a saved
    /// command that justifies one. Another alignment, null or a value refused need nothing.
    #[test]
    fn text_justify_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::ElementKind;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_text_justify.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-element-wrap", "layout-text-justify"]));
        let reread = Project::from_json(&saved.to_string()).unwrap();
        assert!(reread.layouts[0].elements[1].kind.text_justifies());
        assert!(!reread.layouts[0].elements[2].kind.text_justifies());
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            if let ElementKind::Text { text, size, color, bold, .. } = &e.kind {
                e.kind = ElementKind::text(text.clone(), *size, *color, *bold);
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none() && !base["layouts"].to_string().contains("justify"), "a plain text needs nothing");
        // A text written as a list of its fields' values, unnamed, reads as the named one does.
        let listed = |justify: bool| {
            let mut layout = saved["layouts"][0].clone();
            let named = layout["elements"][1]["kind"]["Text"].clone();
            let align = serde_json::to_value(rustgis_map::layout::TextAlign::default()).unwrap();
            layout["elements"][1]["kind"]["Text"] = json!([named["text"], named["size"], named["color"], false, false, align, justify]);
            // As `layout.import` reads it: from its text (a JSON value refuses a list for a variant).
            let text = layout.to_string();
            let read: rustgis_map::layout::Layout = serde_json::from_str(&text).unwrap();
            assert_eq!(read.elements[1].kind.text_justifies(), justify);
            assert!(!text.contains("justify"));
            text
        };
        for (id, params, required) in [
            ("layout.import", json!({"text": listed(true)}), true),
            ("report.existingTemplate", json!({"text": listed(true)}), true),
            ("layout.import", json!({"text": listed(false)}), false),
            ("layout.addElement", json!({"kind": "text", "align": "justify"}), true),
            ("layout.addElement", json!({"kind": "dynamicText", "align": " JUSTIFY "}), true),
            ("layout.update", json!({"element": 2, "align": "justify"}), true),
            ("layout.update", json!({"element": 2, "align": "center"}), false),
            ("layout.update", json!({"element": 2, "align": null}), false),
            ("layout.update", json!({"element": 2, "align": true}), false),
            ("layout.update", json!({"element": 2, "align": "justified"}), false),
            ("layout.import", json!({"text": saved["layouts"][0].to_string()}), true),
            ("layout.import", json!({"text": base["layouts"][0].to_string()}), false),
        ] {
            let script = format!("{id}= {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Text", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Text", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let requires = saved.get("requires").and_then(Value::as_array).cloned().unwrap_or_default();
                assert_eq!(requires.contains(&json!("layout-text-justify")), required, "{id} {params}");
            }
        }
    }

    #[test]
    fn text_polygon_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::ElementKind;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_text_polygon.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-text-polygon"]));
        let reread = Project::from_json(&saved.to_string()).unwrap();
        assert!(reread.layouts[0].elements[1].kind.flow_polygon().is_some());
        assert!(reread.layouts[0].elements[2].kind.flow_polygon().is_none());
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            if let ElementKind::Text { text, size, color, bold, .. } = &e.kind {
                e.kind = ElementKind::text(text.clone(), *size, *color, *bold);
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none() && !base["layouts"].to_string().contains("flowPolygon"), "a plain text needs nothing");
        for (id, params, required) in [
            ("layout.import", json!({"text":saved["layouts"][0].to_string()}), true),
            ("report.existingTemplate", json!({"text":saved["layouts"][0].to_string()}), true),
            ("layout.import", json!({"text":base["layouts"][0].to_string()}), false),
            ("layout.addElement", json!({"kind":"text","flowPolygon":[[0,0],[1,0],[0,1]]}), true),
            ("layout.update", json!({"element":2,"flowPolygon":[[0,0],[1,0],[0,1]]}), true),
            ("layout.update", json!({"element":2,"flowPolygon":null}), false),
        ] {
            let script = format!("{id}= {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Text", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Text", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let requires = saved.get("requires").and_then(Value::as_array).cloned().unwrap_or_default();
                assert_eq!(requires.contains(&json!("layout-text-polygon")), required, "{id} {params}");
            }
        }
    }

    /// A line curved through points is required where it is saved (#5199), so an older reader refuses
    /// the project instead of drawing it straight and saving it again without them; so is a saved
    /// command that gives a line points. A map frame's points and a straight line need nothing.
    #[test]
    fn curved_line_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::ElementKind;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_curved_lines.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-curved-lines"]));
        let reread = Project::from_json(&saved.to_string()).unwrap();
        assert!(reread.layouts[0].elements[1].kind.line_curves() && !reread.layouts[0].elements[2].kind.line_curves());
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            if let ElementKind::Line { points, .. } = &mut e.kind {
                points.clear();
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none() && !base["layouts"].to_string().contains("points"), "a straight line needs nothing");
        let points = json!([[10, 10], [30, 20]]);
        for (id, params, required) in [
            ("layout.addElement", json!({"kind": "arrow", "points": points}), true),
            ("layout.update", json!({"element": 2, "points": points}), true),
            ("layout.update", json!({"element": 2, "points": null}), false),
            ("layout.update", json!({"element": 1, "shape": "polygon", "points": [[0, 0], [1, 0], [1, 1]]}), false),
            ("layout.import", json!({"text": saved["layouts"][0].to_string()}), true),
            ("layout.import", json!({"text": base["layouts"][0].to_string()}), false),
        ] {
            let script = format!("{id}= {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Line", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Line", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let requires = saved.get("requires").and_then(Value::as_array).cloned().unwrap_or_default();
                assert_eq!(requires.contains(&json!("layout-curved-lines")), required, "{id} {params}");
            }
        }
    }

    /// A text whose marks are read is required where it is saved (#5198), so an older reader
    /// refuses the project instead of drawing its marks as typed and saving it again without them;
    /// so is a saved command that has them read. Off, null or a value refused need nothing.
    #[test]
    fn text_markup_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::ElementKind;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_text_markup.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-text-markup"]));
        let reread = Project::from_json(&saved.to_string()).unwrap();
        assert!(reread.layouts[0].elements[1].kind.text_reads_markup());
        assert!(!reread.layouts[0].elements[2].kind.text_reads_markup());
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            if let ElementKind::Text { text, size, color, bold, .. } = &e.kind {
                e.kind = ElementKind::text(text.clone(), *size, *color, *bold);
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none() && !base["layouts"].to_string().contains("markup"), "a plain text needs nothing");
        for (id, params, required) in [
            ("layout.addElement", json!({"kind": "text", "markup": true}), true),
            ("layout.addElement", json!({"kind": "dynamicText", "markup": "true"}), true),
            ("layout.update", json!({"element": 2, "markup": true}), true),
            ("layout.update", json!({"element": 2, "markup": false}), false),
            ("layout.update", json!({"element": 2, "markup": null}), false),
            ("layout.update", json!({"element": 2, "markup": "marks"}), false),
            ("layout.update", json!({"element": 2, "text": "**a**"}), false),
            ("layout.import", json!({"text": saved["layouts"][0].to_string()}), true),
            ("report.existingTemplate", json!({"text": saved["layouts"][0].to_string()}), true),
            ("layout.import", json!({"text": base["layouts"][0].to_string()}), false),
        ] {
            let script = format!("{id}= {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Text", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Text", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let requires = saved.get("requires").and_then(Value::as_array).cloned().unwrap_or_default();
                assert_eq!(requires.contains(&json!("layout-text-markup")), required, "{id} {params}");
            }
        }
    }

    /// A part in a size of its own is required where it is saved (#5198), so a reader of the other
    /// marks refuses the project instead of drawing `{size=…}` as typed; so is a saved command that
    /// gives a text one, or turns on the marks of a text it doesn't hold. A size that isn't read, or
    /// isn't for marks, needs nothing.
    #[test]
    fn a_sized_part_capability_follows_saved_layouts_and_commands() {
        const SIZE: &str = "layout-text-markup-size";
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_text_markup_size.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-text-markup", SIZE]));
        // In a polygon too, which has a capability of its own.
        let mut flowing = fixture;
        let sizes = flowing.layouts[0].elements.iter_mut().find(|e| e.kind.text_sizes_parts()).unwrap();
        if let rustgis_map::layout::ElementKind::Text { flow_polygon, .. } = &mut sizes.kind {
            *flow_polygon = rustgis_map::layout::FlowPolygon::new(vec![(0., 0.), (1., 0.), (0., 1.)]).ok();
        }
        let requires = serde_json::to_value(&flowing).unwrap()["requires"].clone();
        for needed in ["layout-text-markup", SIZE, "layout-text-polygon"] {
            assert!(requires.as_array().unwrap().contains(&json!(needed)), "{requires}");
        }
        let sized = "{size=8}a{/size}";
        let marks = include_str!("../../../schema/fixtures/layout_text_markup.rgis");
        let marks = serde_json::to_value(Project::from_json(marks).unwrap()).unwrap()["layouts"][0].to_string();
        for (id, params, required) in [
            ("layout.addElement", json!({"kind": "text", "text": sized, "markup": true}), true),
            ("layout.addElement", json!({"kind": "text", "text": sized}), false),
            ("layout.addElement", json!({"kind": "text", "text": "{size=8}a", "markup": true}), false),
            ("layout.addElement", json!({"kind": "text", "text": "**a**", "markup": true}), false),
            ("layout.update", json!({"element": 2, "text": sized}), true),
            ("layout.update", json!({"element": 2, "text": sized, "markup": false}), false),
            ("layout.update", json!({"element": 2, "text": "a{size=8}{/size}b"}), true),
            ("layout.addElement", json!({"kind": "text", "text": "a{size=8}{/size}b", "markup": true}), true),
            // The text it turns the marks of on may hold one, whichever it is when it runs.
            ("layout.update", json!({"element": 2, "markup": true}), true),
            ("layout.update", json!({"markup": "true", "text": null}), true),
            ("layout.update", json!({"markup": true, "text": "**a**"}), false),
            ("layout.update", json!({"markup": false}), false),
            ("script.run", json!({"script": "layout.update= {\"markup\": true}"}), true),
            ("layout.import", json!({"text": saved["layouts"][0].to_string()}), true),
            ("report.existingTemplate", json!({"text": saved["layouts"][0].to_string()}), true),
            ("layout.import", json!({"text": marks}), false),
            ("script.run", json!({"script": format!("layout.update= {}", json!({"element": 2, "text": sized}))}), true),
        ] {
            let mut document = serde_json::to_value(Project::default()).unwrap();
            document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Text", "command": id, "params": params}]}]);
            let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
            let requires = saved.get("requires").and_then(Value::as_array).cloned().unwrap_or_default();
            assert_eq!(requires.contains(&json!(SIZE)), required, "{id} {params}");
        }
    }

    /// A text drawn as typed is required where it is saved (#5303), so an older reader refuses the
    /// project instead of filling its dynamic text in and saving it again as such; so is a saved
    /// command that draws one so. Off, null or a value refused need nothing.
    #[test]
    fn text_literal_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::ElementKind;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_text_literal.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-text-literal"]));
        let reread = Project::from_json(&saved.to_string()).unwrap();
        assert!(reread.layouts[0].elements[1].kind.text_is_literal());
        assert!(!reread.layouts[0].elements[2].kind.text_is_literal());
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            if let ElementKind::Text { text, size, color, bold, .. } = &e.kind {
                e.kind = ElementKind::text(text.clone(), *size, *color, *bold);
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none() && !base["layouts"].to_string().contains("literal"), "a plain text needs nothing");
        for (id, params, required) in [
            ("layout.addElement", json!({"kind": "text", "literal": true}), true),
            ("layout.addElement", json!({"kind": "dynamicText", "literal": "true"}), true),
            ("layout.update", json!({"element": 2, "literal": true}), true),
            ("layout.update", json!({"element": 2, "literal": false}), false),
            ("layout.update", json!({"element": 2, "literal": null}), false),
            ("layout.update", json!({"element": 2, "literal": "typed"}), false),
            ("layout.update", json!({"element": 2, "text": "{date}"}), false),
            ("layout.import", json!({"text": saved["layouts"][0].to_string()}), true),
            ("report.existingTemplate", json!({"text": saved["layouts"][0].to_string()}), true),
            ("layout.import", json!({"text": base["layouts"][0].to_string()}), false),
        ] {
            let script = format!("{id}= {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Text", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Text", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let requires = saved.get("requires").and_then(Value::as_array).cloned().unwrap_or_default();
                assert_eq!(requires.contains(&json!("layout-text-literal")), required, "{id} {params}");
            }
        }
    }

    /// A text with a block setting is required where it is saved, so an older reader refuses the
    /// project instead of drawing it at the top, at the usual spacing, as typed, and saving it again
    /// without them; so is a saved command that sets one. The defaults, null and values read as
    /// them need nothing.
    #[test]
    fn text_block_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::ElementKind;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_text_block.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-text-block"]));
        let reread = Project::from_json(&saved.to_string()).unwrap();
        assert!(reread.layouts[0].elements[1].kind.text_uses_block());
        assert!(!reread.layouts[0].elements[2].kind.text_uses_block());
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            if let ElementKind::Text { text, size, color, bold, .. } = &e.kind {
                e.kind = ElementKind::text(text.clone(), *size, *color, *bold);
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none(), "a plain text needs nothing");
        for key in ["valign", "line_spacing", "\"case\""] {
            assert!(!base["layouts"].to_string().contains(key), "nor writes {key}");
        }
        // A name it doesn't know and a spacing that isn't a number read as the defaults.
        let mut damaged = base["layouts"][0].clone();
        damaged["elements"][1]["kind"]["Text"]["valign"] = json!("sideways");
        damaged["elements"][1]["kind"]["Text"]["line_spacing"] = json!("x");
        for (id, params, required) in [
            ("layout.addElement", json!({"kind": "text", "valign": "middle"}), true),
            ("layout.addElement", json!({"kind": "dynamicText", "case": "upper"}), true),
            ("layout.update", json!({"element": 2, "lineSpacing": 1.5}), true),
            ("layout.update", json!({"element": 2, "lineSpacing": "0.75"}), true),
            ("layout.update", json!({"element": 2, "valign": "top", "lineSpacing": 1, "case": "none"}), false),
            ("layout.update", json!({"element": 2, "valign": " Top ", "lineSpacing": "1", "case": "NONE"}), false),
            ("layout.update", json!({"element": 2, "lineSpacing": 1.0}), false),
            ("layout.update", json!({"element": 2, "valign": null, "lineSpacing": null, "case": null}), false),
            ("layout.update", json!({"element": 2, "wrap": false}), false),
            ("layout.import", json!({"text": saved["layouts"][0].to_string()}), true),
            ("layout.import", json!({"text": base["layouts"][0].to_string()}), false),
            ("layout.import", json!({"text": damaged.to_string()}), false),
            ("layout.import", json!({"path": "texts.rgislayout"}), false),
        ] {
            let script = format!("{id}= {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Text", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Text", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let requires = saved.get("requires").and_then(Value::as_array).cloned().unwrap_or_default();
                assert_eq!(requires.contains(&json!("layout-text-block")), required, "{id} {params}");
                assert!(requires.iter().all(|r| r == "layout-text-block"), "{id} {params}: {requires:?}");
            }
        }
    }

    /// A scale bar with details is required where it is saved, so an older reader refuses the project
    /// instead of drawing a plain bar and saving it again without them; so is a saved command that
    /// sets one. The defaults, or a unit label taken back to its abbreviation, need nothing.
    #[test]
    fn scale_bar_details_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::ElementKind;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_scale_bar_details.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        // Its sized bar's text size is the text size capability's, as for any scale bar.
        assert_eq!(saved["requires"], json!(["layout-text-size", "layout-scale-bar-details"]));
        let reread = Project::from_json(&saved.to_string()).unwrap();
        assert!(reread.layouts[0].elements[1].kind.scale_bar_uses_details());
        assert!(!reread.layouts[0].elements[2].kind.scale_bar_uses_details());
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            if let ElementKind::ScaleBar { frame, units, divisions, style, color, fill, .. } = &e.kind {
                let mut plain = ElementKind::scale_bar(*frame);
                if let ElementKind::ScaleBar { units: u, divisions: d, style: st, color: c, fill: f, .. } = &mut plain {
                    (*u, *d, *st, *c, *f) = (*units, *divisions, *style, *color, *fill);
                }
                e.kind = plain;
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none(), "a plain bar needs nothing");
        for key in [
            "subdivisions",
            "divisions_before_zero",
            "label_position",
            "unit_label",
            "unit_label_position",
            "decimals",
            "text_size",
            "\"fit\"",
        ] {
            assert!(!base["layouts"].to_string().contains(key), "nor writes {key}");
        }
        let layout = &saved["layouts"][0];
        let mut position_only = base["layouts"][0].clone();
        position_only["elements"][1]["kind"]["ScaleBar"]["unit_label_position"] = json!("afterBar");
        // One subdivision clamps to none, so a text whose only detail it is needs nothing.
        let mut one_subdivision = base["layouts"][0].clone();
        one_subdivision["elements"][1]["kind"]["ScaleBar"]["subdivisions"] = json!(1);
        for (id, params, required) in [
            ("layout.addElement", json!({"kind": "scaleBar", "subdivisions": 4}), true),
            ("layout.update", json!({"element": 2, "labelPosition": "below"}), true),
            ("layout.update", json!({"element": 2, "unitLabel": ""}), true),
            ("layout.update", json!({"element": 2, "fit": "adjustWidth"}), true),
            // A text size is no detail: the text size capability covers it.
            ("layout.update", json!({"element": 2, "textSize": 9}), false),
            ("layout.addElement", json!({"kind": "scaleBar", "textSize": 12}), false),
            ("layout.update", json!({"element": 2, "unitLabel": null}), false),
            // Fixed decimals, none too, are a detail; "auto" isn't. An update's may be a chart's,
            // which it can't tell apart; an addElement's for a chart is the chart's alone.
            ("layout.addElement", json!({"kind": "scaleBar", "decimals": 0}), true),
            ("layout.addElement", json!({"kind": "scaleBar", "decimals": "auto"}), false),
            ("layout.addElement", json!({"kind": "chart", "decimals": 2}), false),
            ("layout.update", json!({"element": 2, "decimals": 2}), true),
            ("layout.update", json!({"element": 2, "decimals": "2"}), true),
            ("layout.update", json!({"element": 2, "decimals": 2.0}), true),
            ("layout.update", json!({"element": 2, "decimals": "auto"}), false),
            (
                "layout.update",
                json!({"element": 2, "subdivisions": 1, "divisionsBeforeZero": 0, "labelPosition": "above", "unitLabelPosition": "afterLabels", "decimals": "auto", "textSize": null, "fit": "adjustDivisionValue"}),
                false,
            ),
            ("layout.update", json!({"element": 2, "divisions": 3}), false),
            ("layout.import", json!({"text": layout.to_string()}), true),
            ("layout.import", json!({"text": base["layouts"][0].to_string()}), false),
            ("layout.import", json!({"text": position_only.to_string()}), true),
            ("layout.import", json!({"text": one_subdivision.to_string()}), false),
            ("layout.import", json!({"path": "bars.rgislayout"}), false),
        ] {
            let script = format!("{id}= {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Bar", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Bar", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                // Decimals a chart takes too may require its capability as well, and a text size
                // its own.
                let requires = saved.get("requires").and_then(Value::as_array).cloned().unwrap_or_default();
                assert_eq!(requires.contains(&json!("layout-scale-bar-details")), required, "{id} {params}");
                assert!(
                    requires
                        .iter()
                        .all(|r| ["layout-scale-bar-details", "layout-chart-look", "layout-text-size"].contains(&r.as_str().unwrap_or(""))),
                    "{id} {params}"
                );
            }
        }
    }

    /// A chart that faces another (#2487 part 4: mirrored, a fixed maximum, labels hidden) is
    /// required where it is saved, so an older reader refuses the project instead of drawing it
    /// the usual way round, on its own scale, labelled; so is a saved command that sets one. Each
    /// at its default (`false`, `null`, `"auto"`) needs nothing, nor is written.
    #[test]
    fn chart_facing_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::ElementKind;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_chart_facing.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-chart-facing"]));
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            if let ElementKind::Chart { mirror, max, hide_labels, .. } = &mut e.kind {
                (*mirror, *max, *hide_labels) = (false, None, false);
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none(), "a chart drawn the usual way needs nothing");
        for key in ["\"mirror\"", "\"max\"", "\"hide_labels\""] {
            assert!(!base["layouts"].to_string().contains(key), "nor writes {key}");
        }
        // Each one alone requires it.
        for key in ["mirror", "max", "hide_labels"] {
            let mut one = base.clone();
            one["layouts"][0]["elements"][1]["kind"]["Chart"][key] = if key == "max" { json!(100.0) } else { json!(true) };
            let saved = serde_json::to_value(Project::from_json(&one.to_string()).unwrap()).unwrap();
            assert_eq!(saved["requires"], json!(["layout-chart-facing"]), "{key}");
        }
        // A hand-edited maximum not above 0 is let go on read (and said), so it is neither written
        // back nor required.
        let mut kept = base.clone();
        kept["layouts"][0]["elements"][1]["kind"]["Chart"]["max"] = json!(-5.0);
        let saved_kept = serde_json::to_value(Project::from_json(&kept.to_string()).unwrap()).unwrap();
        assert!(saved_kept.get("requires").is_none());
        assert!(saved_kept["layouts"][0]["elements"][1]["kind"]["Chart"].get("max").is_none());
        let mut document = base.clone();
        document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Chart", "command": "layout.import", "params": {"text": saved["layouts"][0].to_string()}}]}]);
        let imported = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
        assert_eq!(imported["requires"], json!(["layout-chart-facing"]));
        for (id, params, required) in [
            ("layout.addElement", json!({"kind": "chart", "mirror": true}), true),
            ("layout.addElement", json!({"kind": "chart", "max": 100}), true),
            ("layout.addElement", json!({"kind": "chart", "hideLabels": true}), true),
            ("layout.addElement", json!({"kind": "chart", "mirror": false, "max": null, "hideLabels": false}), false),
            ("layout.addElement", json!({"kind": "chart", "max": "auto"}), false),
            ("layout.addElement", json!({"kind": "legend", "mirror": true}), false),
            ("layout.update", json!({"element": 2, "mirror": true}), true),
            ("layout.update", json!({"element": 2, "max": 50}), true),
            ("layout.update", json!({"element": 2, "hideLabels": true}), true),
            ("layout.update", json!({"element": 2, "mirror": false, "max": null, "hideLabels": false}), false),
            ("layout.import", json!({"text": base["layouts"][0].to_string()}), false),
        ] {
            let script = format!("{id}= {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Chart", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Chart", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let expected = if required { json!(["layout-chart-facing"]) } else { Value::Null };
                assert_eq!(saved.get("requires").cloned().unwrap_or(Value::Null), expected, "{id} {params}");
            }
        }
    }

    /// A line round a chart's bars (#2487 part 4b) requires `layout-chart-outline`, in a saved
    /// layout and in the commands that give it one; none, null or a width of 0 need nothing.
    #[test]
    fn chart_outline_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::ElementKind;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_chart_outline.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-chart-outline"]));
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            if let ElementKind::Chart { bar_outline, .. } = &mut e.kind {
                *bar_outline = None;
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none(), "a chart without an outline needs nothing");
        assert!(!base["layouts"].to_string().contains("\"bar_outline\""), "nor writes it");
        // One of no width, or below 0 (a hand-edited file), is let go on read: it needs nothing
        // and isn't written back.
        for width in [0.0, -1.0] {
            let mut zero = base.clone();
            zero["layouts"][0]["elements"][1]["kind"]["Chart"]["bar_outline"] = json!({"color": [0, 0, 0, 255], "width": width});
            let saved_zero = serde_json::to_value(Project::from_json(&zero.to_string()).unwrap()).unwrap();
            assert!(saved_zero.get("requires").is_none(), "{width}");
            assert!(!saved_zero["layouts"].to_string().contains("\"bar_outline\""), "{width}");
        }
        let mut document = base.clone();
        document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Chart", "command": "layout.import", "params": {"text": saved["layouts"][0].to_string()}}]}]);
        let imported = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
        assert_eq!(imported["requires"], json!(["layout-chart-outline"]));
        for (id, params, required) in [
            ("layout.addElement", json!({"kind": "chart", "barOutline": {}}), true),
            ("layout.addElement", json!({"kind": "chart", "barOutline": {"color": "#000000", "width": 1}}), true),
            ("layout.addElement", json!({"kind": "chart", "barOutline": {"width": 0}}), false),
            ("layout.addElement", json!({"kind": "chart", "barOutline": null}), false),
            ("layout.addElement", json!({"kind": "legend", "barOutline": {}}), false),
            ("layout.update", json!({"element": 2, "barOutline": {"color": "#C2185B"}}), true),
            ("layout.update", json!({"element": 2, "barOutline": {"width": 0}}), false),
            ("layout.update", json!({"element": 2, "barOutline": {"width": "2"}}), true),
            ("layout.update", json!({"element": 2, "barOutline": {"width": "0"}}), false),
            ("layout.update", json!({"element": 2, "barOutline": null}), false),
            ("layout.import", json!({"text": base["layouts"][0].to_string()}), false),
        ] {
            let script = format!("{id}= {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Chart", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Chart", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let expected = if required { json!(["layout-chart-outline"]) } else { Value::Null };
                assert_eq!(saved.get("requires").cloned().unwrap_or(Value::Null), expected, "{id} {params}");
            }
        }
    }

    /// Each chart form's own capability ([`rustgis_map::layout::ChartForm::capability`], #2860) is one
    /// this RustGIS reads, required by a saved layout with a chart of that form and by a saved
    /// command that draws one: a form added with a capability these lists miss fails here, rather
    /// than being saved without it for an older reader to draw as bars.
    #[test]
    fn each_chart_form_requires_its_own_capability() {
        use rustgis_map::layout::{ChartForm, Element, ElementKind, Layout};
        for form in ChartForm::ALL {
            let Some(capability) = form.capability() else { continue };
            assert!(crate::project::CAPABILITIES.contains(&capability), "{capability} is read");
            assert!(COMMAND_CAPABILITIES.iter().any(|(c, _)| *c == capability), "{capability} for commands");
            let params = json!({"kind": "chart", "form": form.code()});
            assert!(COMMAND_CAPABILITIES.iter().any(|(c, uses)| *c == capability && uses("layout.addElement", &params)));
            let chart = json!({"id": 2, "name": "Chart", "x": 0, "y": 0, "w": 50, "h": 50,
                               "kind": {"Chart": {"frame": 1, "layer": "t", "field": "n", "form": form.code()}}});
            let mut layout = Layout::new("L", 100.0, 100.0);
            layout.elements.push(serde_json::from_value::<Element>(chart).unwrap());
            assert!(matches!(layout.elements[0].kind, ElementKind::Chart { .. }));
            assert_eq!(layout_capabilities(&[layout]), [capability], "{capability} for saved layouts");
        }
    }

    /// A chart drawn as a treemap (#2860) requires `layout-chart-treemap`, in a saved layout and in
    /// the commands that draw one; bars, the default, need nothing. A treemap it can't draw (grouped,
    /// taking a mean) is drawn as bars but keeps its form, so it still requires it.
    #[test]
    fn chart_treemap_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::{ChartForm, ElementKind};
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_chart_treemap.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-chart-treemap"]));
        assert!(matches!(&fixture.layouts[0].elements[1].kind, ElementKind::Chart { form: ChartForm::Treemap, .. }));
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            if let ElementKind::Chart { form, .. } = &mut e.kind {
                *form = ChartForm::Bars;
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none(), "a chart drawn as bars needs nothing");
        assert!(!base["layouts"].to_string().contains("\"form\""), "nor writes its form");
        // Kept though drawn as bars: an older reader would save it again without.
        let mut mean = saved.clone();
        let chart = &mut mean["layouts"][0]["elements"][1]["kind"]["Chart"];
        (chart["group"], chart["statistic"]) = (json!("region"), json!("mean"));
        let saved_mean = serde_json::to_value(Project::from_json(&mean.to_string()).unwrap()).unwrap();
        assert_eq!(saved_mean["requires"], json!(["layout-chart-data", "layout-chart-treemap"]));
        let mut document = base.clone();
        document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Chart", "command": "layout.import", "params": {"text": saved["layouts"][0].to_string()}}]}]);
        let imported = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
        assert_eq!(imported["requires"], json!(["layout-chart-treemap"]));
        for (id, params, required) in [
            ("layout.addElement", json!({"kind": "chart", "form": "treemap"}), true),
            ("layout.addElement", json!({"kind": "chart", "form": "Treemap"}), true),
            ("layout.addElement", json!({"kind": "chart", "form": "bars"}), false),
            ("layout.addElement", json!({"kind": "chart", "form": null}), false),
            ("layout.addElement", json!({"kind": "legend", "form": "treemap"}), false),
            ("layout.update", json!({"element": 2, "form": "treemap"}), true),
            ("layout.update", json!({"element": 2, "form": "bars"}), false),
            ("layout.update", json!({"element": 2, "form": "pie"}), false),
            ("layout.import", json!({"text": base["layouts"][0].to_string()}), false),
        ] {
            let script = format!("{id}= {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Chart", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Chart", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let expected = if required { json!(["layout-chart-treemap"]) } else { Value::Null };
                assert_eq!(saved.get("requires").cloned().unwrap_or(Value::Null), expected, "{id} {params}");
            }
        }
    }

    /// A chart drawn as a range, or keeping a range's second field or end colours (#5314), requires
    /// `layout-chart-range`, in a saved layout and in the commands that give one; bars without them
    /// need nothing.
    #[test]
    fn chart_range_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::{ChartForm, ChartOrder, ElementKind};
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_chart_range.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-chart-range"]));
        let look = fixture.layouts[0].elements[1].kind.chart_look().unwrap();
        assert_eq!((look.form, look.min), (ChartForm::Range, Some(-10.0)));
        let names = fixture.layouts[0].elements[1].kind.chart_end_names();
        assert_eq!(names, Some(["Residents", "visitors"].map(String::from)), "a blank name is its field's");
        // Grouped, a range is one without a second field too, and orders by difference.
        let groups = Project::from_json(include_str!("../../../schema/fixtures/layout_chart_range_groups.rgis")).unwrap();
        assert_eq!(serde_json::to_value(&groups).unwrap()["requires"], json!(["layout-chart-data", "layout-chart-range"]));
        let kind = &groups.layouts[0].elements[1].kind;
        assert_eq!(
            (kind.chart_form(), kind.chart_title().as_deref()),
            (Some(ChartForm::Range), Some("Minimum and maximum of people by region"))
        );
        assert!(matches!(kind, ElementKind::Chart { order: ChartOrder::Difference, field2: None, .. }));
        // Drawn as bars, its second field kept still requires it; without its own keys, nothing.
        let mut kept = fixture;
        if let ElementKind::Chart { form, end_colors, end_names, min, .. } = &mut kept.layouts[0].elements[1].kind {
            (*form, *end_colors, *end_names, *min) = (ChartForm::Bars, None, None, None);
        }
        assert_eq!(serde_json::to_value(&kept).unwrap()["requires"], json!(["layout-chart-range"]));
        if let ElementKind::Chart { field2, .. } = &mut kept.layouts[0].elements[1].kind {
            *field2 = None;
        }
        let base = serde_json::to_value(&kept).unwrap();
        assert!(base.get("requires").is_none(), "{base}");
        for (id, params, required) in [
            ("layout.addElement", json!({"kind": "chart", "form": "range"}), true),
            ("layout.addElement", json!({"kind": "chart", "field2": "b"}), true),
            ("layout.addElement", json!({"kind": "chart", "field2": ""}), false),
            ("layout.addElement", json!({"kind": "legend", "field2": "b"}), false),
            ("layout.update", json!({"element": 2, "endColors": ["#000000", "#FFFFFF"]}), true),
            ("layout.update", json!({"element": 2, "endColors": null, "form": "bars"}), false),
            ("layout.addElement", json!({"kind": "chart", "min": -1}), true),
            ("layout.addElement", json!({"kind": "chart", "min": "auto", "endNames": null}), false),
            ("layout.update", json!({"element": 2, "endNames": ["March", ""]}), true),
            ("layout.import", json!({"text": saved["layouts"][0].to_string()}), true),
        ] {
            let mut document = base.clone();
            document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Chart", "command": id, "params": params}]}]);
            let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
            let expected = if required { json!(["layout-chart-range"]) } else { Value::Null };
            assert_eq!(saved.get("requires").cloned().unwrap_or(Value::Null), expected, "{id} {params}");
        }
        // A profile takes a minimum too, so one alone is read as a profile's, not a range's.
        assert!(!command_uses_chart_range("layout.update", &json!({"element": 2, "min": -1})));
        // An order by difference is a range's; the others are any chart's.
        assert!(command_uses_chart_range("layout.update", &json!({"element": 2, "order": "difference"})));
        assert!(!command_uses_chart_range("layout.update", &json!({"element": 2, "order": "layer"})));
        for (order, required) in [("difference", true), ("layer", false)] {
            let mut layout = base["layouts"][0].clone();
            layout["elements"][1]["kind"]["Chart"]["order"] = json!(order);
            for id in ["layout.import", "report.existingTemplate"] {
                assert_eq!(command_uses_chart_range(id, &json!({"text": layout.to_string()})), required, "{id} {order}");
            }
        }
    }

    /// A chart writing its values as shares (#2860 part 2) requires `layout-chart-percent`, in a
    /// saved layout and in each command that sets it, also where it isn't read (bars); `false` and
    /// `null` need nothing.
    #[test]
    fn chart_percent_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::ElementKind;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_chart_percent.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-chart-look", "layout-chart-treemap", "layout-chart-percent"]));
        // Off, it needs nothing and isn't written; kept on bars, it is still required.
        let mut clean = fixture.clone();
        let mut bars = fixture;
        for (project, on) in [(&mut clean, false), (&mut bars, true)] {
            for e in &mut project.layouts[0].elements {
                if let ElementKind::Chart { percent, form, .. } = &mut e.kind {
                    (*percent, *form) = (on, rustgis_map::layout::ChartForm::Bars);
                }
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert_eq!(base["requires"], json!(["layout-chart-look"]));
        assert!(!base["layouts"].to_string().contains("\"percent\""), "nor writes it");
        assert_eq!(serde_json::to_value(&bars).unwrap()["requires"], json!(["layout-chart-look", "layout-chart-percent"]));
        for (id, params, required) in [
            ("layout.addElement", json!({"kind": "chart", "percent": true}), true),
            ("layout.addElement", json!({"kind": "chart", "percent": false}), false),
            ("layout.addElement", json!({"kind": "chart", "percent": null}), false),
            ("layout.addElement", json!({"kind": "legend", "percent": true}), false),
            ("layout.update", json!({"element": 2, "percent": true}), true),
            ("layout.update", json!({"element": 2, "percent": false}), false),
            ("layout.import", json!({"text": saved["layouts"][0].to_string()}), true),
            ("report.existingTemplate", json!({"text": saved["layouts"][0].to_string()}), true),
            ("layout.import", json!({"text": base["layouts"][0].to_string()}), false),
        ] {
            let script = format!("{id}= {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Chart", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Chart", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let requires = saved.get("requires").and_then(Value::as_array).cloned().unwrap_or_default();
                assert_eq!(requires.contains(&json!("layout-chart-percent")), required, "{id} {params}: {requires:?}");
            }
        }
    }

    /// A table's fields, text size and header (#3409) require `layout-table-look`, in a saved
    /// layout and in a saved command.
    #[test]
    fn table_look_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::{ElementKind, TABLE_TEXT_PT};
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_table_look.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-table-look"]));
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            if let ElementKind::Table { fields, text_size, header, .. } = &mut e.kind {
                (*text_size, *header) = (TABLE_TEXT_PT, true);
                fields.clear();
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none(), "a plain table needs nothing");
        for (id, params, required) in [
            ("layout.addElement", json!({"kind": "table", "fields": ["name"]}), true),
            ("layout.addElement", json!({"kind": "table", "textSize": 12}), true),
            ("layout.addElement", json!({"kind": "table", "header": false}), true),
            ("layout.addElement", json!({"kind": "table", "fields": [], "textSize": 8, "header": true}), false),
            ("layout.addElement", json!({"kind": "table", "fields": null, "textSize": null, "header": null}), false),
            ("layout.update", json!({"element": 2, "fields": []}), true),
            ("layout.update", json!({"element": 2, "header": true}), true),
            ("layout.update", json!({"element": 2, "fields": null, "header": null}), false),
            ("layout.import", json!({"text": saved["layouts"][0].to_string()}), true),
            ("layout.import", json!({"text": base["layouts"][0].to_string()}), false),
        ] {
            let script = format!("{id}= {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Table", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Table", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let expected = if required { json!(["layout-table-look"]) } else { Value::Null };
                assert_eq!(saved.get("requires").cloned().unwrap_or(Value::Null), expected, "{id} {params}");
            }
        }
    }

    /// A table's sort and row switches (#3409) require `layout-table-rows`, in a saved layout and
    /// in a saved command.
    #[test]
    fn table_rows_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::ElementKind;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_table_rows.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-table-rows"]));
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            if let ElementKind::Table { sort, descending, selected_only, .. } = &mut e.kind {
                (*sort, *descending, *selected_only) = (None, false, false);
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none(), "a plain table needs nothing");
        for (id, params, required) in [
            ("layout.addElement", json!({"kind": "table", "sort": "name"}), true),
            ("layout.addElement", json!({"kind": "table", "descending": true}), true),
            ("layout.addElement", json!({"kind": "table", "selectedOnly": true}), true),
            ("layout.addElement", json!({"kind": "table", "sort": null, "descending": false, "selectedOnly": false}), false),
            ("layout.update", json!({"element": 2, "descending": false}), true),
            ("layout.update", json!({"element": 2, "sort": null, "selectedOnly": null}), false),
            ("layout.import", json!({"text": saved["layouts"][0].to_string()}), true),
            ("layout.import", json!({"text": base["layouts"][0].to_string()}), false),
        ] {
            let script = format!("{id}= {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Table", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Table", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let expected = if required { json!(["layout-table-rows"]) } else { Value::Null };
                assert_eq!(saved.get("requires").cloned().unwrap_or(Value::Null), expected, "{id} {params}");
            }
        }
    }

    /// A colorbar's label size and decimals (#3437) require `layout-colorbar-labels`, in a saved
    /// layout and in a saved command.
    #[test]
    fn colorbar_labels_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::{COLORBAR_TEXT_PT, ElementKind};
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_colorbar_labels.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-colorbar-labels"]));
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            if let ElementKind::Colorbar { text_size, decimals, .. } = &mut e.kind {
                (*text_size, *decimals) = (COLORBAR_TEXT_PT, None);
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none(), "a plain colorbar needs nothing");
        for (id, params, required) in [
            ("layout.addElement", json!({"kind": "colorbar", "textSize": 12}), true),
            ("layout.addElement", json!({"kind": "colorbar", "decimals": 0}), true),
            ("layout.addElement", json!({"kind": "colorbar", "textSize": 8, "decimals": "auto"}), false),
            ("layout.addElement", json!({"kind": "colorbar", "textSize": null, "decimals": null}), false),
            ("layout.import", json!({"text": saved["layouts"][0].to_string()}), true),
            ("layout.import", json!({"text": base["layouts"][0].to_string()}), false),
        ] {
            let script = format!("{id}= {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Bar", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Bar", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let has = saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-colorbar-labels")));
                assert_eq!(has, required, "{id} {params}");
            }
        }
    }

    /// A north arrow's font (#3467) requires `layout-north-arrow-font`, in a saved layout and in
    /// a saved command.
    #[test]
    fn north_arrow_font_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::{ElementKind, FontFamily};
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_north_arrow_font.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-north-arrow-font"]));
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            if let ElementKind::NorthArrow { font, font_name, .. } = &mut e.kind {
                (*font, *font_name) = (FontFamily::Sans, None);
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none(), "a plain north arrow needs nothing");
        // Project texts a step opens: without the header an older reader would drop the font.
        let mut headerless = saved.clone();
        headerless.as_object_mut().unwrap().remove("requires");
        let mut generic = headerless.clone();
        generic["layouts"][0]["elements"][1]["kind"]["NorthArrow"].as_object_mut().unwrap().remove("font_name");
        // Its key written with an escape, in a project whose name doesn't spell it.
        let mut escaped = headerless.clone();
        escaped["name"] = json!("Arrow");
        let escaped = escaped.to_string().replace("\"font", "\"\\u0066ont");
        let stepped = |params: Value| {
            let mut p = base.clone();
            p["tasks"] = json!([{"name": "Inner", "steps": [{"title": "Add", "command": "layout.addElement", "params": params}]}]);
            p.to_string()
        };
        for (id, params, required) in [
            ("project.openText", json!({"text": headerless.to_string()}), true),
            ("project.openText", json!({"text": saved.to_string()}), true),
            ("project.openText", json!({"text": generic.to_string()}), true),
            ("project.openText", json!({"text": escaped}), true),
            ("project.openText", json!({"text": stepped(json!({"kind": "northArrow", "font": "serif"}))}), true),
            ("project.openText", json!({"text": stepped(json!({"kind": "text", "font": "serif"}))}), false),
            ("project.openText", json!({"text": base.to_string()}), false),
            // Left out on purpose: it names no element kind, and a text takes a font too.
            ("layout.update", json!({"element": 2, "font": "serif"}), false),
            ("layout.addElement", json!({"kind": "northArrow", "font": "serif"}), true),
            ("layout.addElement", json!({"kind": "northArrow", "font": "DejaVu Serif"}), true),
            ("layout.addElement", json!({"kind": "northArrow", "font": "sans-serif"}), false),
            ("layout.addElement", json!({"kind": "northArrow", "font": null}), false),
            ("layout.addElement", json!({"kind": "text", "font": "serif"}), false),
            ("layout.import", json!({"text": saved["layouts"][0].to_string()}), true),
            ("layout.import", json!({"text": base["layouts"][0].to_string()}), false),
        ] {
            let script = format!("{id} {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Arrow", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Arrow", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let has = saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-north-arrow-font")));
                assert_eq!(has, required, "{id} {params}");
            }
        }
    }

    /// A scale bar's halo (#3633) requires `layout-scale-bar-halo` only while it is on.
    #[test]
    fn scale_bar_halo_capability_follows_saved_layouts() {
        use rustgis_map::layout::ElementKind;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_scale_bar_halo.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-scale-bar-halo"]));
        let mut off = fixture;
        for e in &mut off.layouts[0].elements {
            if let ElementKind::ScaleBar { halo, .. } = &mut e.kind {
                halo.on = false;
            }
        }
        assert!(serde_json::to_value(&off).unwrap().get("requires").is_none());
        let mut headerless = saved;
        headerless.as_object_mut().unwrap().remove("requires");
        for (id, params, required) in [
            ("project.openText", json!({"text": headerless.to_string()}), true),
            ("project.openText", json!({"text": serde_json::to_value(&off).unwrap().to_string()}), false),
            ("layout.import", json!({"text": headerless["layouts"][0].to_string()}), true),
        ] {
            let mut document = serde_json::to_value(&off).unwrap();
            document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Bar", "command": id, "params": params}]}]);
            let kept = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
            let has = kept["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-scale-bar-halo")));
            assert_eq!(has, required, "{id} {params}");
        }
    }

    /// A north arrow's SVG (#4308) requires `layout-north-arrow-svg` only while it has one.
    #[test]
    fn north_arrow_svg_capability_follows_saved_layouts() {
        use rustgis_map::layout::ElementKind;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_north_arrow_svg.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-north-arrow-svg"]));
        let mut off = fixture;
        for e in &mut off.layouts[0].elements {
            if let ElementKind::NorthArrow { svg, .. } = &mut e.kind {
                *svg = None;
            }
        }
        assert!(serde_json::to_value(&off).unwrap().get("requires").is_none());
        let mut headerless = saved;
        headerless.as_object_mut().unwrap().remove("requires");
        for (id, params, required) in [
            ("project.openText", json!({"text": headerless.to_string()}), true),
            ("project.openText", json!({"text": serde_json::to_value(&off).unwrap().to_string()}), false),
            ("layout.import", json!({"text": headerless["layouts"][0].to_string()}), true),
            ("layout.addElement", json!({"kind": "northArrow", "svg": "<svg/>"}), true),
            ("layout.addElement", json!({"kind": "northArrow", "path": "n.svg"}), true),
            ("layout.addElement", json!({"kind": "northArrow", "svg": null}), false),
            ("layout.addElement", json!({"kind": "northArrow"}), false),
            ("layout.update", json!({"element": 2, "svg": "<svg/>", "x": 20}), true),
            ("layout.update", json!({"element": 2, "svg": null}), false),
            ("layout.update", json!({"element": 2, "svg": " "}), false),
            ("layout.update", json!({"element": 2, "x": 20}), false),
        ] {
            let step = [ModelStep { tool: id.into(), params: params.clone() }];
            assert_eq!(model_capabilities(&step, None).contains(&"layout-north-arrow-svg"), required, "{id} {params}");
        }
    }

    /// A north arrow's halo (#3645) requires `layout-north-arrow-halo` only while it is on.
    #[test]
    fn north_arrow_halo_capability_follows_saved_layouts() {
        use rustgis_map::layout::ElementKind;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_north_arrow_halo.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-north-arrow-halo"]));
        let mut off = fixture;
        for e in &mut off.layouts[0].elements {
            if let ElementKind::NorthArrow { halo, .. } = &mut e.kind {
                halo.on = false;
            }
        }
        assert!(serde_json::to_value(&off).unwrap().get("requires").is_none());
        let mut headerless = saved;
        headerless.as_object_mut().unwrap().remove("requires");
        for (id, params, required) in [
            ("project.openText", json!({"text": headerless.to_string()}), true),
            ("project.openText", json!({"text": serde_json::to_value(&off).unwrap().to_string()}), false),
            ("layout.import", json!({"text": headerless["layouts"][0].to_string()}), true),
        ] {
            let mut document = serde_json::to_value(&off).unwrap();
            document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Arrow", "command": id, "params": params}]}]);
            let kept = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
            let has = kept["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-north-arrow-halo")));
            assert_eq!(has, required, "{id} {params}");
        }
    }

    /// A legend's halo (#3722) requires `layout-legend-halo` only while it is on.
    #[test]
    fn legend_halo_capability_follows_saved_layouts() {
        use rustgis_map::layout::ElementKind;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_legend_halo.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-legend-halo"]));
        let mut off = fixture;
        for e in &mut off.layouts[0].elements {
            if let ElementKind::Legend { halo, .. } = &mut e.kind {
                halo.on = false;
            }
        }
        assert!(serde_json::to_value(&off).unwrap().get("requires").is_none());
        let mut headerless = saved;
        headerless.as_object_mut().unwrap().remove("requires");
        for (id, params, required) in [
            ("project.openText", json!({"text": headerless.to_string()}), true),
            ("project.openText", json!({"text": serde_json::to_value(&off).unwrap().to_string()}), false),
            ("layout.import", json!({"text": headerless["layouts"][0].to_string()}), true),
        ] {
            let mut document = serde_json::to_value(&off).unwrap();
            document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Legend", "command": id, "params": params}]}]);
            let kept = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
            let has = kept["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-legend-halo")));
            assert_eq!(has, required, "{id} {params}");
        }
    }

    /// A turned element requires `layout-element-rotation` in a layout and in a saved step that
    /// imports or scripts one; an upright one requires nothing.
    #[test]
    fn element_rotation_capability_follows_saved_layouts_and_steps() {
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_element_rotation.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-element-rotation"]));
        let mut off = fixture;
        off.layouts[0].elements[0].rotation = 0.0;
        assert!(serde_json::to_value(&off).unwrap().get("requires").is_none());
        let mut headerless = saved;
        headerless.as_object_mut().unwrap().remove("requires");
        let script = |turn: i32| format!("layout.addElement {}", json!({"kind": "rectangle", "rotation": turn}));
        for (id, params, required) in [
            ("layout.import", json!({"text": headerless["layouts"][0].to_string()}), true),
            ("layout.import", json!({"text": serde_json::to_value(&off.layouts[0]).unwrap().to_string()}), false),
            ("script.run", json!({"script": script(30)}), true),
            ("script.run", json!({"script": script(0)}), false),
            ("layout.addElement", json!({"kind": "text", "rotation": 30}), false),
        ] {
            let mut document = serde_json::to_value(&off).unwrap();
            document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Turn", "command": id, "params": params}]}]);
            let kept = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
            let has = kept["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-element-rotation")));
            assert_eq!(has, required, "{id} {params}");
        }
    }

    /// A text's halo (#3690) requires `layout-text-halo` only while it is on.
    #[test]
    fn text_halo_capability_follows_saved_layouts() {
        use rustgis_map::layout::ElementKind;
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_text_halo.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-text-halo"]));
        let mut off = fixture;
        for e in &mut off.layouts[0].elements {
            if let ElementKind::Text { halo, .. } = &mut e.kind {
                halo.on = false;
            }
        }
        assert!(serde_json::to_value(&off).unwrap().get("requires").is_none());
        let mut headerless = saved;
        headerless.as_object_mut().unwrap().remove("requires");
        for (id, params, required) in [
            ("project.openText", json!({"text": headerless.to_string()}), true),
            ("project.openText", json!({"text": serde_json::to_value(&off).unwrap().to_string()}), false),
            ("layout.import", json!({"text": headerless["layouts"][0].to_string()}), true),
        ] {
            let mut document = serde_json::to_value(&off).unwrap();
            document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Text", "command": id, "params": params}]}]);
            let kept = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
            let has = kept["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-text-halo")));
            assert_eq!(has, required, "{id} {params}");
        }
    }

    /// A text's outline, or its fill taken away (#3459), requires `layout-text-outline`, in a saved
    /// layout and in a saved command; a solid text without an outline doesn't.
    #[test]
    fn text_outline_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::{ElementKind, TextFill};
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_text_outline.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-text-outline"]));
        let with = |outline: bool, fill: TextFill| {
            let mut p = fixture.clone();
            for e in &mut p.layouts[0].elements {
                if let ElementKind::Text { outline: o, fill: f, .. } = &mut e.kind {
                    *f = fill;
                    if !outline {
                        *o = None;
                    }
                }
            }
            p
        };
        let requires = |p: &Project| serde_json::to_value(p).unwrap().get("requires").cloned();
        assert_eq!(requires(&with(true, TextFill::Solid)), Some(json!(["layout-text-outline"])));
        let off = with(false, TextFill::Solid);
        assert_eq!(requires(&off), None);
        let mut headerless = saved;
        headerless.as_object_mut().unwrap().remove("requires");
        for (id, params, required) in [
            ("project.openText", json!({"text": headerless.to_string()}), true),
            ("project.openText", json!({"text": serde_json::to_value(&off).unwrap().to_string()}), false),
            ("layout.import", json!({"text": headerless["layouts"][0].to_string()}), true),
            ("layout.addElement", json!({"kind": "text", "outline": {"width": 1}}), true),
            ("layout.addElement", json!({"kind": " DynamicText", "outline": {}}), true),
            ("layout.addElement", json!({"kind": "text", "outline": {}, "fill": "None"}), true),
            ("layout.addElement", json!({"kind": "text", "fill": "none"}), true),
            ("layout.addElement", json!({"kind": "text", "fill": "solid", "outline": null}), false),
            ("layout.addElement", json!({"kind": "rectangle", "outline": "#112233", "fill": "#445566"}), false),
            ("layout.update", json!({"element": 2, "outline": {}}), false),
        ] {
            let mut document = serde_json::to_value(&off).unwrap();
            document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Text", "command": id, "params": params}]}]);
            let kept = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
            let has = kept["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-text-outline")));
            assert_eq!(has, required, "{id} {params}");
        }
    }

    /// Hatched letters (#3459) require `layout-text-hatch`, in a saved layout, an imported one and
    /// a saved command that gives a hatch; an outline alone doesn't.
    #[test]
    fn text_hatch_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::{ElementKind, TextFill};
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_text_hatch.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-text-hatch"]));
        let mut solid = fixture.clone();
        for e in &mut solid.layouts[0].elements {
            if let ElementKind::Text { fill, .. } = &mut e.kind {
                *fill = TextFill::Solid;
            }
        }
        assert_eq!(serde_json::to_value(&solid).unwrap().get("requires"), None);
        let mut headerless = saved;
        headerless.as_object_mut().unwrap().remove("requires");
        // A fill named in capitals, which a layout's reader takes as a hatch all the same.
        let mut shouted = headerless["layouts"][0].clone();
        for e in shouted["elements"].as_array_mut().unwrap() {
            if e["kind"]["Text"]["fill"].get("hatch").is_some() {
                e["kind"]["Text"]["fill"] = json!(" HATCH");
            }
        }
        let shouted = shouted.to_string();
        assert!(shouted.contains("HATCH") && !shouted.contains("\"hatch"));
        for (id, params, required) in [
            ("project.openText", json!({"text": headerless.to_string()}), true),
            ("project.openText", json!({"text": serde_json::to_value(&solid).unwrap().to_string()}), false),
            ("layout.import", json!({"text": headerless["layouts"][0].to_string()}), true),
            ("layout.import", json!({"text": shouted}), true),
            ("layout.addElement", json!({"kind": "text", "fill": {"hatch": {"angle": 30}}}), true),
            ("layout.addElement", json!({"kind": " DynamicText", "fill": {"hatch": null}}), true),
            ("layout.addElement", json!({"kind": "text", "fill": " Hatch"}), true),
            ("layout.addElement", json!({"kind": "text", "fill": "none", "outline": {}}), false),
            ("layout.addElement", json!({"kind": "rectangle", "fill": "#445566"}), false),
            ("layout.update", json!({"element": 2, "fill": {"hatch": {}}}), false),
        ] {
            let mut document = serde_json::to_value(&solid).unwrap();
            document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Text", "command": id, "params": params}]}]);
            let kept = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
            let has = kept["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-text-hatch")));
            assert_eq!(has, required, "{id} {params}");
        }
    }

    /// A scale bar's font (#3468) requires `layout-scale-bar-font`, in a saved layout and in
    /// a saved command.
    #[test]
    fn scale_bar_font_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::{ElementKind, FontFamily};
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_scale_bar_font.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-scale-bar-font"]));
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            if let ElementKind::ScaleBar { font, font_name, .. } = &mut e.kind {
                (*font, *font_name) = (FontFamily::Sans, None);
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none(), "a plain scale bar needs nothing");
        // Project texts a step opens: without the header an older reader would drop the font.
        let mut headerless = saved.clone();
        headerless.as_object_mut().unwrap().remove("requires");
        let mut generic = headerless.clone();
        generic["layouts"][0]["elements"][1]["kind"]["ScaleBar"].as_object_mut().unwrap().remove("font_name");
        // Its key written with an escape, in a project whose name doesn't spell it.
        let mut escaped = headerless.clone();
        escaped["name"] = json!("Bar");
        let escaped = escaped.to_string().replace("\"font", "\"\\u0066ont");
        let stepped = |params: Value| {
            let mut p = base.clone();
            p["tasks"] = json!([{"name": "Inner", "steps": [{"title": "Add", "command": "layout.addElement", "params": params}]}]);
            p.to_string()
        };
        for (id, params, required) in [
            ("project.openText", json!({"text": headerless.to_string()}), true),
            ("project.openText", json!({"text": saved.to_string()}), true),
            ("project.openText", json!({"text": generic.to_string()}), true),
            ("project.openText", json!({"text": escaped}), true),
            ("project.openText", json!({"text": stepped(json!({"kind": "scaleBar", "font": "serif"}))}), true),
            ("project.openText", json!({"text": stepped(json!({"kind": "text", "font": "serif"}))}), false),
            ("project.openText", json!({"text": base.to_string()}), false),
            // Left out on purpose: it names no element kind, and a text takes a font too.
            ("layout.update", json!({"element": 2, "font": "serif"}), false),
            ("layout.addElement", json!({"kind": "scaleBar", "font": "serif"}), true),
            ("layout.addElement", json!({"kind": "scaleBar", "font": "DejaVu Serif"}), true),
            ("layout.addElement", json!({"kind": "scaleBar", "font": "sans-serif"}), false),
            ("layout.addElement", json!({"kind": "scaleBar", "font": null}), false),
            ("layout.addElement", json!({"kind": "text", "font": "serif"}), false),
            ("layout.import", json!({"text": saved["layouts"][0].to_string()}), true),
            ("layout.import", json!({"text": base["layouts"][0].to_string()}), false),
        ] {
            let script = format!("{id} {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Bar", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Bar", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let has = saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-scale-bar-font")));
                assert_eq!(has, required, "{id} {params}");
            }
        }
    }

    #[test]
    fn field_identity_is_preserved_and_required_in_a_plain_saved_project() {
        let project = Project::from_json(include_str!("../../../schema/fixtures/field_origin.rgis")).unwrap();
        let saved = serde_json::to_value(&project).unwrap();
        assert_eq!(saved["requires"], json!(["field-origin"]));
        let reopened = Project::from_json(&saved.to_string()).unwrap();
        assert_eq!(reopened.origin_id, project.origin_id);
        assert_eq!(reopened.field_origin, project.field_origin);
        let mut invalid = saved.clone();
        invalid["field_origin"]["area"] = json!("not-an-id");
        assert!(Project::from_json(&invalid.to_string()).unwrap_err().contains("identity"));
        let mut clean = Project::new("Legacy");
        assert!(serde_json::to_value(&clean).unwrap().get("requires").is_none());
        clean.origin_id = "0123456789abcdef0123456789abcdef".into();
        assert_eq!(serde_json::to_value(&clean).unwrap()["requires"], json!(["field-origin"]));
    }

    /// A return check (a package's or an area's generation) is kept on saving and requires its own
    /// capability; an invalid one is refused, and an area never packaged has none and requires nothing.
    #[test]
    fn field_generation_is_preserved_and_required_and_must_be_an_identity() {
        let project = Project::from_json(include_str!("../../../schema/fixtures/field_generation.rgis")).unwrap();
        let saved = serde_json::to_value(&project).unwrap();
        assert_eq!(saved["requires"], json!(["field-origin", "field-generation"]));
        let reopened = Project::from_json(&saved.to_string()).unwrap();
        assert_eq!(reopened.field_origin, project.field_origin);
        assert_eq!(reopened.field_origin.as_ref().map(|o| o.generation.as_str()), Some("8899aabbccddeeff0011223344556677"));
        let mut invalid = saved.clone();
        invalid["field_origin"]["generation"] = json!("not-an-id");
        assert!(Project::from_json(&invalid.to_string()).unwrap_err().contains("identity"));
        // The same for an area's own, once it holds a snapshot of a map.
        let mut with_area = Project::from_json(include_str!("../../../schema/fixtures/field_origin.rgis")).unwrap();
        with_area.offline_areas.push(super::super::OfflineArea {
            id: "0123456789abcdef0123456789abcdef".into(),
            name: "Field".into(),
            map: "Map".into(),
            extent: rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0),
            created: 0.0,
            synced: 0.0,
            generation: String::new(),
            returned: Vec::new(),
            ids: Default::default(),
            conflicts: Default::default(),
            data: with_area.map().clone(),
        });
        assert_eq!(serde_json::to_value(&with_area).unwrap()["requires"], json!(["field-origin"]));
        with_area.offline_areas[0].generation = "8899aabbccddeeff0011223344556677".into();
        let saved = serde_json::to_value(&with_area).unwrap();
        assert_eq!(saved["requires"], json!(["field-origin", "field-generation"]));
        let mut invalid = saved;
        invalid["offline_areas"][0]["generation"] = json!("nope");
        assert!(Project::from_json(&invalid.to_string()).unwrap_err().contains("identity"));
    }

    /// The versions an offline area's conflicts kept are saved again as they were read, one of each
    /// kind, and require their own capability, which goes once none is left.
    #[test]
    fn offline_area_conflicts_are_preserved_and_required() {
        use crate::project::ConflictKind;
        let project = Project::from_json(include_str!("../../../schema/fixtures/field_conflicts.rgis")).unwrap();
        let kept = &project.offline_areas[0].conflicts;
        let kinds: Vec<ConflictKind> = kept.iter().map(|c| c.kind).collect();
        assert_eq!(kinds, [ConflictKind::Replaced, ConflictKind::Deleted, ConflictKind::Kept, ConflictKind::Dropped]);
        assert_eq!(kept[0].values[1], ("pop_max".to_string(), rustgis_data::Value::Int(1200)));
        assert_eq!(kept[0].geometry, Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(12.5, 41.9))));
        // A shape that lost with none: the feature had no shape.
        assert!(kept[1].shape && kept[1].geometry.is_none());
        assert!(!kept[3].shape && kept[3].package == "a1b2c3d4e5f60718293a4b5c6d7e8f90");
        let saved = serde_json::to_value(&project).unwrap();
        assert!(saved["requires"].as_array().unwrap().contains(&json!("field-conflicts")), "{}", saved["requires"]);
        assert_eq!(Project::from_json(&saved.to_string()).unwrap().offline_areas[0].conflicts, *kept);
        // An Undo step's copy of the project shares each one, and so does a list changed after it.
        let mut copy = project.clone();
        copy.offline_areas[0].conflicts.remove(0);
        assert!(std::sync::Arc::ptr_eq(&copy.offline_areas[0].conflicts[0], &project.offline_areas[0].conflicts[1]));
        let mut none = project.clone();
        none.offline_areas[0].conflicts = Default::default();
        let saved = serde_json::to_value(&none).unwrap();
        assert!(!saved["requires"].as_array().unwrap().contains(&json!("field-conflicts")), "{}", saved["requires"]);
        // A kind this version doesn't know is refused, not read as another.
        let mut strange = serde_json::to_value(&project).unwrap();
        strange["offline_areas"][0]["conflicts"][0]["kind"] = json!("merged");
        assert!(Project::from_json(&strange.to_string()).is_err());
    }

    /// A package's identity, and an area's list of packages brought back, are kept on saving and
    /// require their own capability; an invalid one is refused.
    #[test]
    fn field_package_ids_are_preserved_and_required_and_must_be_identities() {
        let project = Project::from_json(include_str!("../../../schema/fixtures/field_package.rgis")).unwrap();
        let saved = serde_json::to_value(&project).unwrap();
        assert_eq!(saved["requires"], json!(["field-origin", "field-generation", "field-package"]));
        let reopened = Project::from_json(&saved.to_string()).unwrap();
        assert_eq!(reopened.field_origin.as_ref().map(|o| o.package.as_str()), Some("a1b2c3d4e5f60718293a4b5c6d7e8f90"));
        assert_eq!(reopened.field_origin.as_ref().map(|o| o.ids.clone()), Some([(1, 120)].into()));
        let mut invalid = saved.clone();
        invalid["field_origin"]["package"] = json!("not-an-id");
        assert!(Project::from_json(&invalid.to_string()).unwrap_err().contains("identity"));
        // Hostile highest ids, whose next id no GeoPackage or PostGIS table could hold, are refused
        // too, from the largest such a feature can have (`i64::MAX`) up; the one below it is kept.
        for bad in [json!(u64::MAX), json!(u64::MAX - 1), json!(i64::MAX.unsigned_abs() + 1), json!(i64::MAX.unsigned_abs())] {
            let mut invalid = saved.clone();
            invalid["field_origin"]["ids"] = json!({"1": bad});
            assert!(Project::from_json(&invalid.to_string()).unwrap_err().contains("identity"), "{bad}");
        }
        // Floors on their own, with no package identity, require the capability too, and are kept.
        let mut floors = Project::from_json(include_str!("../../../schema/fixtures/field_origin.rgis")).unwrap();
        floors.field_origin.as_mut().unwrap().ids = [(1, 7)].into();
        let kept = serde_json::to_value(&floors).unwrap();
        assert!(kept["requires"].as_array().unwrap().contains(&json!("field-package")), "{}", kept["requires"]);
        assert_eq!(Project::from_json(&kept.to_string()).unwrap().field_origin.unwrap().ids, floors.field_origin.as_ref().unwrap().ids);
        let mut largest = saved.clone();
        largest["field_origin"]["ids"] = json!({"1": i64::MAX.unsigned_abs() - 1});
        assert!(Project::from_json(&largest.to_string()).is_ok());
        let mut with_area = Project::from_json(include_str!("../../../schema/fixtures/field_origin.rgis")).unwrap();
        with_area.offline_areas.push(super::super::OfflineArea {
            id: "0123456789abcdef0123456789abcdef".into(),
            name: "Field".into(),
            map: "Map".into(),
            extent: rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0),
            created: 0.0,
            synced: 0.0,
            generation: String::new(),
            returned: vec!["a1b2c3d4e5f60718293a4b5c6d7e8f90".into()],
            ids: Default::default(),
            conflicts: Default::default(),
            data: with_area.map().clone(),
        });
        let saved = serde_json::to_value(&with_area).unwrap();
        assert_eq!(saved["requires"], json!(["field-origin", "field-package"]));
        assert_eq!(Project::from_json(&saved.to_string()).unwrap().offline_areas[0].returned, with_area.offline_areas[0].returned);
        // The ids an area's packages gave require it too, on their own.
        let mut only_ids = with_area.clone();
        only_ids.offline_areas[0].returned.clear();
        only_ids.offline_areas[0].ids = [(1, 120)].into();
        assert_eq!(serde_json::to_value(&only_ids).unwrap()["requires"], json!(["field-origin", "field-package"]));
        // The same bound for an area's: refused from `i64::MAX` up, the one below it kept.
        for bad in [json!(u64::MAX), json!(i64::MAX.unsigned_abs())] {
            let mut hostile = saved.clone();
            hostile["offline_areas"][0]["ids"] = json!({"1": bad});
            assert!(Project::from_json(&hostile.to_string()).unwrap_err().contains("identity"), "{bad}");
        }
        let mut largest = saved.clone();
        largest["offline_areas"][0]["ids"] = json!({"1": i64::MAX.unsigned_abs() - 1});
        assert!(Project::from_json(&largest.to_string()).is_ok());
        let mut invalid = saved;
        invalid["offline_areas"][0]["returned"] = json!(["nope"]);
        assert!(Project::from_json(&invalid.to_string()).unwrap_err().contains("identity"));
    }

    #[test]
    fn normalized_legend_capability_follows_maps_and_offline_snapshots() {
        let mut p = Project::from_json(include_str!("../../../schema/fixtures/normalized_legend.rgis")).unwrap();
        assert_eq!(p.map().tiles[0].legends.len(), 1);
        let url = p.map().tiles[0].legends[0].url.clone();
        assert!(url.len() > rustgis_map::tiles::MAX_LEGEND_URL);
        let saved = serde_json::to_value(&p).unwrap();
        assert_eq!(saved["requires"], json!(["normalized-legend-urls"]));
        assert_eq!(json_bytes(&map_file_bytes(p.map()).unwrap())["requires"], saved["requires"]);
        p.offline_areas.push(super::super::OfflineArea {
            id: String::new(),
            name: "Field".into(),
            map: "Map".into(),
            extent: rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0),
            created: 0.0,
            synced: 0.0,
            generation: String::new(),
            returned: Vec::new(),
            ids: Default::default(),
            conflicts: Default::default(),
            data: p.map().clone(),
        });
        p.maps[0].tiles.clear();
        assert_eq!(serde_json::to_value(&p).unwrap()["requires"], json!(["normalized-legend-urls"]));
        let reopened = Project::from_json(&saved.to_string()).unwrap();
        assert_eq!(reopened.map().tiles[0].legends[0].url, url);
    }

    /// Legacy files still open; a save names terrain features an older format-2 reader loses.
    #[test]
    fn terrain_headers_follow_the_saved_payload_including_offline_snapshots() {
        let mut p = Project::from_json(include_str!("../../../schema/fixtures/terrain_water.rgis")).unwrap();
        let saved = serde_json::to_value(&p).unwrap();
        assert_eq!(saved["format"], 2);
        assert_eq!(saved["requires"], json!(["terrain-water"]));
        assert_eq!(json_bytes(&map_file_bytes(p.map()).unwrap())["requires"], saved["requires"]);
        let loaded = Project::from_json(&saved.to_string()).unwrap();
        assert_eq!(loaded.map().view.terrain, p.map().view.terrain);
        p.offline_areas.push(super::super::OfflineArea {
            id: String::new(),
            name: "Field".into(),
            map: "Map".into(),
            extent: rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0),
            created: 0.0,
            synced: 0.0,
            generation: String::new(),
            returned: Vec::new(),
            ids: Default::default(),
            conflicts: Default::default(),
            data: p.map().clone(),
        });
        p.maps[0].view.terrain = None;
        assert_eq!(serde_json::to_value(&p).unwrap()["requires"], json!(["terrain-water"]));
        p.offline_areas.clear();
        let clean = serde_json::to_value(&p).unwrap();
        assert!(clean.get("requires").is_none());
        assert!(json_bytes(&map_file_bytes(p.map()).unwrap()).get("requires").is_none());
        assert!(Project::from_json(include_str!("../../../schema/fixtures/terrain_water_v2.rgis")).is_ok());
        // A shore band other than the default is named too (#1915); the default needs nothing more.
        let mut shore = Project::from_json(include_str!("../../../schema/fixtures/terrain_water_shore_v2.rgis")).unwrap();
        assert_eq!(serde_json::to_value(&shore).unwrap()["requires"], json!(["terrain-water", "terrain-water-shore"]));
        assert_eq!(shore.map().view.terrain.as_ref().and_then(|t| t.water.as_ref()).map(|w| w.shore), Some(0.0));
        shore.maps[0].view.terrain.as_mut().and_then(|t| t.water.as_mut()).unwrap().shore = rustgis_map::view::WATER_SHORE;
        assert_eq!(serde_json::to_value(&shore).unwrap()["requires"], json!(["terrain-water"]));
        let mut unknown = saved;
        unknown["requires"] = json!(["future-terrain"]);
        assert!(Project::from_json(&unknown.to_string()).unwrap_err().contains("future-terrain"));
    }

    #[test]
    fn jpeg_placement_requires_exif_only_when_the_scan_was_turned() {
        let mut p = Project::from_json(include_str!("../../../schema/fixtures/scan_exif.rgis")).unwrap();
        let layer = &p.map().layers[0];
        let saved = serde_json::to_value(&p).unwrap();
        assert_eq!(saved["requires"], json!(["scan-exif"]));
        assert_eq!(json_bytes(&map_file_bytes(p.map()).unwrap())["requires"], saved["requires"]);
        assert_eq!(json_bytes(&layer_file_bytes(layer).unwrap())["requires"], saved["requires"]);
        p.maps[0].layers[0].raster.as_mut().unwrap().scan_exif = None;
        let legacy = serde_json::to_value(&p).unwrap();
        assert!(legacy.get("requires").is_none());
        assert!(legacy["maps"][0]["layers"][0]["raster"].get("scan_exif").is_none());
    }

    #[test]
    fn a_turned_scan_requires_scan_turn_and_an_unturned_one_nothing() {
        let mut p = Project::from_json(include_str!("../../../schema/fixtures/scan_turn.rgis")).unwrap();
        let layer = &p.map().layers[0];
        assert_eq!(layer.raster.as_ref().unwrap().turn, Some(30.0));
        let saved = serde_json::to_value(&p).unwrap();
        assert_eq!(saved["requires"], json!(["scan-turn"]));
        assert_eq!(json_bytes(&map_file_bytes(p.map()).unwrap())["requires"], saved["requires"]);
        assert_eq!(json_bytes(&layer_file_bytes(layer).unwrap())["requires"], saved["requires"]);
        p.maps[0].layers[0].raster.as_mut().unwrap().turn = None;
        let plain = serde_json::to_value(&p).unwrap();
        assert!(plain.get("requires").is_none());
        assert!(plain["maps"][0]["layers"][0]["raster"].get("turn").is_none());
    }

    /// A Zarr window following the time slider (#1720) is required by name in a project, a map
    /// file and a layer file: an older reader would drop it and read the whole map at each step.
    #[test]
    fn a_zarr_window_is_required_where_it_is_saved() {
        let mut p = Project::from_json(include_str!("../../../schema/fixtures/zarr_window.rgis")).unwrap();
        let layer = p.map().layers[0].clone();
        assert_eq!(
            layer.raster.as_ref().and_then(|r| r.time_zarr.as_ref()).and_then(|z| z.window),
            Some([1526419, 1162633, 1526643, 1162857])
        );
        let saved = serde_json::to_value(&p).unwrap();
        assert_eq!(saved["requires"], json!(["zarr-window"]));
        assert_eq!(json_bytes(&map_file_bytes(p.map()).unwrap())["requires"], saved["requires"]);
        assert_eq!(json_bytes(&layer_file_bytes(&layer).unwrap())["requires"], saved["requires"]);
        // The whole variable following the slider needs nothing new.
        if let Some(z) = p.maps[0].layers[0].raster.as_mut().and_then(|r| r.time_zarr.as_mut()) {
            z.window = None;
        }
        assert!(serde_json::to_value(&p).unwrap().get("requires").is_none());
        let mut unknown = saved;
        unknown["requires"] = json!(["zarr-window", "future-zarr"]);
        assert!(Project::from_json(&unknown.to_string()).unwrap_err().contains("future-zarr"));
    }

    /// A project's coordinate system (#2032 C3a) is required by name: an older reader would save
    /// the project again without it. A project without one needs nothing, even while it waits to
    /// take one from its first layer (as every new project does), and one listing a capability this
    /// release lacks is still refused by name.
    #[test]
    fn a_project_coordinate_system_is_required_where_it_is_saved() {
        let text = include_str!("../../../schema/fixtures/project_crs.rgis");
        let mut p = Project::from_json(text).unwrap();
        assert_eq!(p.coordinate_system, Some(rustgis_data::raster::Crs::Epsg(2056)));
        assert!(p.crs_from_first_layer);
        let saved = serde_json::to_value(&p).unwrap();
        assert_eq!(saved["requires"], json!(["project-crs"]));
        assert_eq!(saved["coordinate_system"], json!({"Epsg": 2056}));
        p.coordinate_system = None;
        let waiting = serde_json::to_value(&p).unwrap();
        assert!(waiting.get("requires").is_none() && waiting["crs_from_first_layer"] == json!(true));
        p.crs_from_first_layer = false;
        let clean = serde_json::to_value(&p).unwrap();
        assert!(clean.get("requires").is_none() && clean.get("coordinate_system").is_none() && clean.get("crs_from_first_layer").is_none());
        let mut newer: Value = serde_json::from_str(text).unwrap();
        newer["requires"] = json!(["project-crs", "future-crs"]);
        assert!(Project::from_json(&newer.to_string()).unwrap_err().contains("future-crs"));
    }

    /// A blank basemap's paper colour (#2532) is required by name in a project and a map file: an
    /// older reader would draw the paper white and save the colour away. Default paper needs nothing.
    #[test]
    fn a_blank_paper_colour_is_required_where_it_is_saved() {
        let mut p = Project::from_json(include_str!("../../../schema/fixtures/blank_paper.rgis")).unwrap();
        assert_eq!(p.map().blank_paper(), Some(rustgis_map::Rgba::rgb(241, 234, 223)));
        let saved = serde_json::to_value(&p).unwrap();
        assert_eq!(saved["requires"], json!(["blank-paper"]));
        assert_eq!(saved["maps"][0]["paper"], json!([241, 234, 223, 255]));
        assert_eq!(json_bytes(&map_file_bytes(p.map()).unwrap())["requires"], saved["requires"]);
        p.maps[0].paper = None;
        let clean = serde_json::to_value(&p).unwrap();
        assert!(clean.get("requires").is_none());
        assert!(clean["maps"][0].get("paper").is_none());
        // A saved command that gives the blank basemap a colour needs it too; null or
        // another basemap doesn't.
        for (params, capability) in [
            (json!({"name": "blank", "color": "#F1EADF"}), Some("blank-paper")),
            (json!({"name": "Blank", "color": "#101820"}), Some("blank-paper")),
            (json!({"name": "blank", "color": "#ffffff"}), Some("blank-paper-white")),
            (json!({"name": "blank", "color": "invalid"}), None),
            (json!({"name": "blank", "color": null}), None),
            (json!({"name": "blank"}), None),
            (json!({"name": "paper", "color": "#F1EADF"}), None),
        ] {
            let script = format!("# Paper\nmap.basemap= {params}");
            for (field, value) in [
                ("tasks", json!([{"name": "Task", "steps": [{"title": "Paper", "command": "map.basemap", "params": params}]}])),
                (
                    "tasks",
                    json!([{"name": "Script", "steps": [{"title": "Paper", "command": "script.run", "params": {"script": script}}]}]),
                ),
                ("notebooks", json!([{"name": "Notebook", "cells": [{"kind": "code", "source": script}]}])),
            ] {
                let mut document = clean.clone();
                document[field] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                if let Some(capability) = capability {
                    assert_eq!(saved["requires"], json!([capability]), "{field} {params}");
                } else {
                    assert!(saved.get("requires").is_none(), "{field} {params}");
                }
            }
        }
        let mut unknown = saved;
        unknown["requires"] = json!(["blank-paper", "future-paper"]);
        assert!(Project::from_json(&unknown.to_string()).unwrap_err().contains("future-paper"));
    }

    /// The white-paper fixture (#3606) opens with its paper white, not the theme's default, and
    /// saves again requiring both capabilities: its paper and its task that sets white paper.
    #[test]
    fn the_white_paper_fixture_keeps_its_white_paper() {
        let p = Project::from_json(include_str!("../../../schema/fixtures/blank_paper_white.rgis")).unwrap();
        assert_eq!(p.map().paper, Some(rustgis_map::Rgba::rgb(255, 255, 255)));
        assert_eq!(p.map().blank_paper(), Some(rustgis_map::Rgba::rgb(255, 255, 255)));
        let saved = serde_json::to_value(&p).unwrap();
        assert_eq!(saved["requires"], json!(["blank-paper", "blank-paper-white"]));
        assert_eq!(saved["maps"][0]["paper"], json!([255, 255, 255, 255]));
    }

    /// A map frame's border other than the default (#2557) is required where it is saved, so an
    /// older reader refuses the project instead of drawing the default line and saving it so. The
    /// default border is not written and needs nothing.
    #[test]
    fn frame_border_capability_follows_saved_layouts_and_commands() {
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_frame_border.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-frame-border"]));
        let frames = &saved["layouts"][0]["elements"];
        assert!(frames[0]["kind"]["MapFrame"].get("border_color").is_none());
        assert!(frames[0]["kind"]["MapFrame"].get("border_width").is_none());
        assert_eq!(frames[1]["kind"]["MapFrame"]["border_width"], json!(0.0));
        assert_eq!(frames[2]["kind"]["MapFrame"]["border_color"], json!([200, 184, 154, 255]));
        let reopened = Project::from_json(&saved.to_string()).unwrap();
        assert_eq!(reopened.layouts, fixture.layouts);
        let mut clean = fixture;
        for e in &mut clean.layouts[0].elements {
            if let rustgis_map::layout::ElementKind::MapFrame { border_color, border_width, .. } = &mut e.kind {
                *border_color = rustgis_map::layout::FRAME_BORDER_COLOR;
                *border_width = rustgis_map::layout::FRAME_BORDER_WIDTH;
            }
        }
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none(), "default borders need nothing");
        // A saved update that changes a border needs it; null only gives the default back.
        for (params, required) in [
            (json!({"element": 1, "border": {"width": 0}}), true),
            (json!({"element": 1, "border": {"color": "#C8B89A"}}), true),
            (json!({"element": 1, "border": null}), false),
            (json!({"element": 1, "name": "Main"}), false),
        ] {
            let script = format!("layout.update {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Border", "command": "layout.update", "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Border", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                if required {
                    assert_eq!(saved["requires"], json!(["layout-frame-border"]), "{params}");
                } else {
                    assert!(saved.get("requires").is_none(), "{params}");
                }
            }
        }
        // An imported layout's text with a changed border needs it; with the default, none.
        for (layout, required) in [(&saved["layouts"][0], true), (&base["layouts"][0], false)] {
            let params = json!({"text": layout.to_string()});
            let mut document = base.clone();
            document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Import", "command": "layout.import", "params": params}]}]);
            let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
            assert_eq!(saved.get("requires").is_some(), required, "{layout}");
        }
        let mut unknown = saved;
        unknown["requires"] = json!(["layout-frame-border", "future-border"]);
        assert!(Project::from_json(&unknown.to_string()).unwrap_err().contains("future-border"));
    }

    /// A layout's page colour (#2855) is required where it is saved, so an older reader refuses
    /// the project instead of opening the page white and saving it so. A white page is not
    /// written and needs nothing; neither do a saved layout.page that gives white or null.
    #[test]
    fn page_color_capability_follows_saved_layouts_and_commands() {
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_page_color.rgis")).unwrap();
        let saved = serde_json::to_value(&fixture).unwrap();
        assert_eq!(saved["requires"], json!(["layout-page-color"]));
        assert_eq!(saved["layouts"][0]["paper"], json!([11, 27, 43, 255]));
        let mut clean = fixture;
        clean.layouts[0].paper = None;
        let base = serde_json::to_value(&clean).unwrap();
        assert!(base.get("requires").is_none() && base["layouts"][0].get("paper").is_none(), "a white page needs nothing");
        for (params, required) in [
            (json!({"color": "#0B1B2B"}), true),
            (json!({"color": " #0b1b2b "}), true),
            (json!({"color": "#FFFFFF"}), false),
            (json!({"color": "#ffffff"}), false),
            (json!({"color": null}), false),
            (json!({"orientation": "portrait"}), false),
        ] {
            let script = format!("layout.page {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Page", "command": "layout.page", "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Page", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let expected = if required { json!(["layout-page-color"]) } else { Value::Null };
                assert_eq!(saved.get("requires").cloned().unwrap_or(Value::Null), expected, "{params}");
            }
        }
        // An imported layout's text with a page colour needs it; a white one, none.
        for (layout, required) in [(&saved["layouts"][0], true), (&base["layouts"][0], false)] {
            let mut document = base.clone();
            document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Import", "command": "layout.import", "params": {"text": layout.to_string()}}]}]);
            let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
            assert_eq!(saved.get("requires").is_some(), required, "{layout}");
        }
    }

    /// A layout text holding a layer statistic (#2853) is required where it is saved, so an older
    /// reader refuses the project by name instead of printing the token; a text with other tokens,
    /// or braces that aren't one, needs nothing.
    #[test]
    fn text_statistics_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::{ElementKind, Layout};
        // The fixture the schema check opens lists it.
        let fixture = Project::from_json(include_str!("../../../schema/fixtures/layout_text_statistics.rgis")).unwrap();
        assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["layout-text-statistics"]));
        let with_text = |text: &str| {
            let mut p = Project::default();
            let mut l = Layout::new("L", 100.0, 100.0);
            l.add("T", (10.0, 10.0, 50.0, 10.0), ElementKind::text(text, 12.0, rustgis_map::Rgba::rgb(0, 0, 0), false));
            p.layouts.push(l);
            serde_json::to_value(&p).unwrap()
        };
        let saved = with_text("{count:Sites} sites");
        assert_eq!(saved["requires"], json!(["layout-text-statistics"]));
        assert_eq!(Project::from_json(&saved.to_string()).unwrap().layouts[0].elements.len(), 1);
        let base = with_text("{scale} {count:} {foo}");
        assert_eq!(base.get("requires"), None);
        let layout = saved["layouts"][0].to_string();
        let data = {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD.encode(&layout)
        };
        for (id, params, required) in [
            ("layout.addElement", json!({"kind": "text", "text": "{sum:Sites:visits}"}), true),
            ("layout.addElement", json!({"kind": "text", "text": "{scale}"}), false),
            ("layout.addElement", json!({"kind": "legend", "title": "{count:Sites}"}), false),
            ("layout.update", json!({"element": 1, "text": "Mean {mean:Sites:visits}"}), true),
            ("layout.update", json!({"element": 1, "text": "{sum:Sites}"}), false),
            ("layout.update", json!({"element": 1, "x": 3}), false),
            ("layout.publication", json!({"extent": [-1, -1, 1, 1], "title": "{count:Sites}"}), true),
            ("layout.publication", json!({"extent": [-1, -1, 1, 1], "sources": ["Data", "{mean:Sites:visits}"]}), true),
            ("layout.publication", json!({"extent": [-1, -1, 1, 1], "author": "{max:Sites:visits}"}), true),
            ("layout.publication", json!({"extent": [-1, -1, 1, 1], "title": "{scale} {projection}", "sources": "Data"}), false),
            // A title, subtitle, note or author given as a list is joined with a space, and the sources
            // and the reference with a line break, so a token may be split across their entries; the
            // headings are each a text of their own.
            ("layout.publication", json!({"extent": [-1, -1, 1, 1], "title": ["{count:New", "York}"]}), true),
            ("layout.publication", json!({"extent": [-1, -1, 1, 1], "note": ["Data", "{sum:Sites:visits}"]}), true),
            ("layout.publication", json!({"extent": [-1, -1, 1, 1], "sources": ["{count:New", "York}"]}), true),
            ("layout.publication", json!({"extent": [-1, -1, 1, 1], "reference": ["{sum:Sites:vis", "its}"]}), true),
            ("layout.publication", json!({"extent": [-1, -1, 1, 1], "headings": ["{count:New", "York}"]}), false),
            ("layout.import", json!({"text": layout}), true),
            // A report section's template is a layout file read as `layout.import` reads it.
            ("report.existingTemplate", json!({"text": layout}), true),
            ("report.existingTemplate", json!({"data": data}), true),
        ] {
            let script = format!("{id} {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Figure", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Figure", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let expected = if required { json!(["layout-text-statistics"]) } else { Value::Null };
                assert_eq!(saved["requires"], expected, "{id} {params}");
            }
        }
    }

    /// A presentation's map page draws its title over its map frame, where a layer statistic is
    /// filled in (#2853), so it is required where it is saved, in a project or a command; the title
    /// of a page with no map frame, or without a token, needs nothing.
    #[test]
    fn text_statistics_capability_follows_presentation_map_pages() {
        let map_page =
            |title: &str| json!({"title": title, "kind": {"type": "map", "map": "World", "center": {"x": 0, "y": 0}, "widthM": 1000}});
        let blank_page = |title: &str| json!({"title": title, "kind": {"type": "blank", "text": "", "background": [255, 255, 255, 255]}});
        let presentation = |page: Value| json!({"name": "P", "width": 297, "height": 210, "pages": [page]}).to_string();
        let base = serde_json::to_value(Project::default()).unwrap();
        let data = |title: &str| {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD.encode(presentation(map_page(title)))
        };
        for (page, required) in [(map_page("{count:Sites}"), true), (map_page("Sites"), false), (blank_page("{count:Sites}"), false)] {
            let mut document = base.clone();
            document["presentations"] = json!([{"name": "P", "width": 297, "height": 210, "pages": [page.clone()]}]);
            let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
            let expected = if required { json!(["layout-text-statistics"]) } else { Value::Null };
            assert_eq!(saved.get("requires").cloned().unwrap_or(Value::Null), expected, "{page}");
        }
        for (id, params, required) in [
            ("presentation.mapPage", json!({"title": "{count:Sites}"}), true),
            ("presentation.mapPage", json!({"title": "Sites"}), false),
            ("presentation.updatePage", json!({"page": 0, "title": "{sum:Sites:visits}"}), true),
            ("presentation.blankPage", json!({"title": "{count:Sites}"}), false),
            ("presentation.import", json!({"text": presentation(map_page("{count:Sites}"))}), true),
            ("presentation.import", json!({"text": presentation(map_page("Sites"))}), false),
            ("presentation.import", json!({"text": presentation(blank_page("{count:Sites}"))}), false),
            // It reads `data` (base64) before `text`.
            ("presentation.import", json!({"data": data("{count:Sites}")}), true),
            ("presentation.import", json!({"data": data("Sites"), "text": presentation(map_page("{count:Sites}"))}), false),
        ] {
            let script = format!("{id} {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Page", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Page", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let expected = if required { json!(["layout-text-statistics"]) } else { Value::Null };
                assert_eq!(saved.get("requires").cloned().unwrap_or(Value::Null), expected, "{id} {params}");
            }
        }
    }

    /// A legend's, scale bar's or grid's text size other than its default (#2581) is required
    /// where it is saved, so an older reader refuses the project instead of drawing it at the
    /// default and saving it so. Default sizes are not written and need nothing.
    #[test]
    fn text_size_capability_follows_saved_layouts_and_commands() {
        use rustgis_map::layout::{ElementKind, GRID_LABEL_PT, LEGEND_TEXT_PT, SCALE_BAR_TEXT_PT};
        let legends = Project::from_json(include_str!("../../../schema/fixtures/layout_legend_text.rgis")).unwrap();
        let bars = Project::from_json(include_str!("../../../schema/fixtures/layout_scale_grid_text.rgis")).unwrap();
        for fixture in [&legends, &bars] {
            let saved = serde_json::to_value(fixture).unwrap();
            assert_eq!(saved["requires"], json!(["layout-text-size"]));
            assert_eq!(Project::from_json(&saved.to_string()).unwrap().layouts, fixture.layouts);
        }
        let elements = &serde_json::to_value(&legends).unwrap()["layouts"][0]["elements"];
        assert!(elements[1]["kind"]["Legend"].get("text_size").is_none());
        assert_eq!(elements[2]["kind"]["Legend"]["text_size"], json!(18.0));
        let elements = &serde_json::to_value(&bars).unwrap()["layouts"][0]["elements"];
        assert_eq!(elements[0]["kind"]["MapFrame"]["grid"]["label_size"], json!(14.0));
        assert!(elements[1]["kind"]["ScaleBar"].get("text_size").is_none());
        assert_eq!(elements[2]["kind"]["ScaleBar"]["text_size"], json!(16.0));
        // Each size alone needs it; all at their defaults, nothing.
        let sized = |grid: bool, bar: bool| {
            let mut p = bars.clone();
            for e in &mut p.layouts[0].elements {
                match &mut e.kind {
                    ElementKind::MapFrame { grid: Some(g), .. } if !grid => g.label_size = GRID_LABEL_PT,
                    ElementKind::ScaleBar { text_size, .. } if !bar => *text_size = SCALE_BAR_TEXT_PT,
                    _ => {}
                }
            }
            serde_json::to_value(&p).unwrap()
        };
        assert_eq!(sized(true, false)["requires"], json!(["layout-text-size"]), "a grid's size alone");
        assert_eq!(sized(false, true)["requires"], json!(["layout-text-size"]), "a scale bar's size alone");
        let mut clean = legends;
        for e in &mut clean.layouts[0].elements {
            if let ElementKind::Legend { text_size, .. } = &mut e.kind {
                *text_size = LEGEND_TEXT_PT;
            }
        }
        assert!(serde_json::to_value(&clean).unwrap().get("requires").is_none(), "a legend at its default");
        let base = sized(false, false);
        assert!(base.get("requires").is_none(), "default sizes need nothing");
        // A saved command that sizes one needs it; null or the element's default only give the
        // default. An update isn't told which element it sizes: any textSize but null needs it.
        for (id, params, required) in [
            ("layout.update", json!({"element": 2, "textSize": 18}), true),
            ("layout.update", json!({"element": 2, "textSize": 9}), true),
            ("layout.update", json!({"element": 3, "textSize": 8}), true),
            ("layout.update", json!({"element": 2, "textSize": null}), false),
            ("layout.update", json!({"element": 2, "title": "Key"}), false),
            ("layout.update", json!({"element": 1, "grid": {"labelSize": 12}}), true),
            ("layout.update", json!({"element": 1, "grid": {"labelSize": 8}}), false),
            ("layout.update", json!({"element": 1, "grid": {"labelSize": null}}), false),
            ("layout.update", json!({"element": 1, "grid": false}), false),
            ("layout.addElement", json!({"kind": "legend", "textSize": 6}), true),
            ("layout.addElement", json!({"kind": "legend", "textSize": 9}), false),
            ("layout.addElement", json!({"kind": "legend", "textSize": 8}), true),
            ("layout.addElement", json!({"kind": "legend"}), false),
            ("layout.addElement", json!({"kind": "scaleBar", "textSize": 12}), true),
            ("layout.addElement", json!({"kind": "scaleBar", "textSize": 8}), false),
            ("layout.addElement", json!({"kind": "scaleBar"}), false),
            ("layout.addElement", json!({"kind": "grid", "labelSize": 12}), true),
            ("layout.addElement", json!({"kind": "grid", "labelSize": null}), false),
            ("layout.addElement", json!({"kind": "text", "text": "textSize", "size": 18}), false),
        ] {
            let script = format!("{id} {params}");
            for value in [
                json!([{"name": "Task", "steps": [{"title": "Size", "command": id, "params": params}]}]),
                json!([{"name": "Script", "steps": [{"title": "Size", "command": "script.run", "params": {"script": script}}]}]),
            ] {
                let mut document = base.clone();
                document["tasks"] = value;
                let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
                let expected = if required { json!(["layout-text-size"]) } else { Value::Null };
                assert_eq!(saved["requires"], expected, "{id} {params}");
            }
        }
        // An imported layout's text with a sized element needs it; with the defaults, none.
        let legend_layout = serde_json::to_value(
            Project::from_json(include_str!("../../../schema/fixtures/layout_legend_text.rgis")).unwrap(),
        )
        .unwrap()["layouts"][0]
            .clone();
        for (layout, required) in [
            (legend_layout, true),
            (sized(true, false)["layouts"][0].clone(), true),
            (sized(false, true)["layouts"][0].clone(), true),
            (base["layouts"][0].clone(), false),
        ] {
            let params = json!({"text": layout.to_string()});
            let mut document = base.clone();
            document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Import", "command": "layout.import", "params": params}]}]);
            let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
            assert_eq!(saved.get("requires").is_some(), required, "{layout}");
        }
        let mut unknown = serde_json::to_value(&bars).unwrap();
        unknown["requires"] = json!(["layout-text-size", "future-legend"]);
        assert!(Project::from_json(&unknown.to_string()).unwrap_err().contains("future-legend"));
    }

    /// Nondefault relief effects survive project, map and layer files; ordinary relief needs none.
    #[test]
    fn relief_headers_cover_each_effect_and_clean_controls() {
        let raster: rustgis_map::raster::RasterLayer = serde_json::from_value(json!({
            "style": {"renderer": {"ShadedRelief": {"band": 0, "ramp": null, "azimuth": 315.0, "altitude": 45.0, "z_factor": 1.0}}}
        }))
        .unwrap();
        let clean = Layer::new_raster(1, "DEM", raster);
        for field in [
            "shadow",
            "sky",
            "fill",
            "rock",
            "ambient",
            "balanced",
            "shadow_softness",
            "aerial",
            "terrain_type",
            "flats",
            "generalize",
            "adapt",
            "z_adjust",
            "tones",
            "texture",
            "rock_hachures",
            "stops",
            "sun_color",
            "shadow_color",
        ] {
            let mut value = serde_json::to_value(&clean).unwrap();
            value["raster"]["style"]["renderer"]["ShadedRelief"][field] = match field {
                "rock" => serde_json::to_value(rustgis_map::raster::Rock::DEFAULT).unwrap(),
                "rock_hachures" => serde_json::to_value(rustgis_map::raster::RockHachures::DEFAULT).unwrap(),
                "stops" => json!({"at": [[0.0, [0, 0, 0, 255]], [9.0, [255, 255, 255, 255]]]}),
                "flats" => json!({"amount": 0.0, "size": 6}),
                "z_adjust" => json!({"power": 0.664, "factor": 0.024}),
                "tones" => json!({"flat": [1, 2, 3, 255]}),
                "balanced" => json!(true),
                "sun_color" | "shadow_color" => serde_json::to_value(rustgis_map::Rgba::rgb(0xFF, 0xFB, 0xF3)).unwrap(),
                _ => json!(0.4),
            };
            let layer: Layer = serde_json::from_value(value).unwrap();
            let mut p = Project::new("Relief");
            p.maps[0].layers.push(layer.clone());
            for document in [
                serde_json::to_value(&p).unwrap(),
                json_bytes(&map_file_bytes(p.map()).unwrap()),
                json_bytes(&layer_file_bytes(&layer).unwrap()),
            ] {
                let needs = match field {
                    "ambient" | "balanced" => "shaded-relief-light",
                    "shadow_softness" => "shaded-relief-shadow-softness",
                    "aerial" => "shaded-relief-aerial",
                    "terrain_type" => "shaded-relief-terrain-type",
                    "flats" => "shaded-relief-flats",
                    "generalize" => "shaded-relief-generalize",
                    "adapt" => "shaded-relief-adapt",
                    "z_adjust" => "shaded-relief-z-scaling",
                    "tones" => "shaded-relief-tones",
                    "texture" => "shaded-relief-texture",
                    "rock_hachures" => "shaded-relief-rock-hachures",
                    "stops" => "raster-color-stops",
                    "sun_color" | "shadow_color" => "shaded-relief-light-color",
                    _ => "shaded-relief-effects",
                };
                assert_eq!(document["requires"], json!([needs]), "{field}: {document}");
            }
        }
        assert!(json_bytes(&layer_file_bytes(&clean).unwrap()).get("requires").is_none());
    }

    /// Tasks, scripts and command notebook cells need ordered-export support when replayed;
    /// default exports, unrelated parameters and notebook prose retain legacy compatibility.
    #[test]
    fn table_export_order_capability_follows_saved_commands() {
        let mut fixture = Project::from_json(include_str!("../../../schema/fixtures/table_export_order.rgis")).unwrap();
        assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["table-export-order"]));
        fixture.tasks.clear();
        let base = serde_json::to_value(&fixture).unwrap();
        for (params, required) in [
            (json!({"table":"ranked","path":"top.csv"}), false),
            (json!({"sort":null,"limit":null}), false),
            (json!({"sort":[{"field":"score","descending":true}]}), true),
            (json!({"limit":0}), true),
        ] {
            let script = format!("# Export\nshare.exportTable= {params}");
            for (field, value) in [
                ("tasks", json!([{"name":"Export","steps":[{"title":"Top","command":"share.exportTable","params":params}]}])),
                ("tasks", json!([{"name":"Script","steps":[{"title":"Top","command":"script.run","params":{"script":script}}]}])),
                ("notebooks", json!([{"name":"Commands","cells":[{"kind":"code","source":script}]}])),
                (
                    "gp_history",
                    json!([{"tool":"Export Table","params":{},"command":["share.exportTable",params],"ok":true,"messages":[],"millis":0}]),
                ),
            ] {
                let mut document = base.clone();
                document[field] = value;
                let project = Project::from_json(&document.to_string()).unwrap();
                let saved = serde_json::to_value(&project).unwrap();
                assert_eq!(saved.get("requires"), required.then(|| json!(["table-export-order"])).as_ref(), "{field} {params}");
                let reopened = Project::from_json(&saved.to_string()).unwrap();
                assert_eq!(serde_json::to_value(reopened).unwrap().get("requires"), saved.get("requires"));
            }
        }
        let script = "share.exportTable {\"limit\":1}";
        let mut document = base;
        document["tasks"] =
            json!([{"name":"Unrelated","steps":[{"title":"Other","command":"layer.addDataText","params":{"sort":[],"limit":1}}]}]);
        document["notebooks"] = json!([
            {"name":"Notes","cells":[{"kind":"markdown","source":script}]},
            {"name":"Comments","cells":[{"kind":"code","source":format!("# {script}")}]},
            {"name":"Foreign","cells":[{"kind":"code","source":script}],"jupyter":{"metadata":{"kernelspec":{"language":"python"}}}}
        ]);
        let project = Project::from_json(&document.to_string()).unwrap();
        assert!(serde_json::to_value(project).unwrap().get("requires").is_none());
        assert!(rustgis_analysis::resolve_published("share.exportTable").is_none(), "models and web tools execute analysis tools only");
    }

    #[test]
    fn crs_wkt_direct_walk_matches_saves_wkt_across_all_fields() {
        use rustgis_data::raster::Crs;
        use rustgis_data::{Dataset, GeometryType};

        fn payload_saves_wkt(p: &Project) -> bool {
            struct Payload<'a>(&'a Project);
            impl Serialize for Payload<'_> {
                fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                    Project::serialize(self.0, serializer)
                }
            }
            rustgis_data::raster::crs::saves_wkt(&Payload(p))
        }

        fn populated_project() -> Project {
            let mut p = Project::default();
            let mut layer = Layer::new(1, Dataset::new("pts", GeometryType::Point, vec![]));
            layer.source = Some(rustgis_map::source::SourceLayer::default());
            let mut map = Map::new("Map");
            map.layers.push(layer);
            p.maps = vec![map.clone()];
            p.tables.push(super::super::Table::new(1, Dataset::new("tbl", GeometryType::None, vec![])));
            p.workspaces.push(crate::cmd::imagery::Workspace {
                name: "ws".into(),
                kind: "ortho".into(),
                images: vec![],
                cell_size: None,
                crs: None,
                projected_cell_size: None,
                method: "first".into(),
            });
            p.offline_areas.push(super::super::OfflineArea {
                id: String::new(),
                name: "Field".into(),
                map: "Map".into(),
                extent: rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0),
                created: 0.0,
                synced: 0.0,
                generation: String::new(),
                returned: Vec::new(),
                ids: Default::default(),
                conflicts: Default::default(),
                data: map,
            });
            p
        }

        let grads = r#"GEOGCS["NTF (Paris)",DATUM["Nouvelle_Triangulation_Francaise_Paris",SPHEROID["Clarke 1880 (IGN)",6378249.2,293.466021293627,AUTHORITY["EPSG","7011"]],AUTHORITY["EPSG","6807"]],PRIMEM["Paris",2.33722917,AUTHORITY["EPSG","8903"]],UNIT["grad",0.0157079632679489,AUTHORITY["EPSG","9105"]]]"#;
        let wkt_crs = rustgis_data::raster::wkt::crs_from_wkt(grads).unwrap();
        let plain_custom = Crs::parse("+proj=robin +lon_0=0 +datum=WGS84 +units=m +no_defs").unwrap();
        assert!(wkt_crs.needs_wkt());
        assert!(!plain_custom.needs_wkt());

        let base = populated_project();
        assert!(!project_any_saved_crs(&base, Crs::needs_wkt));
        assert_eq!(project_any_saved_crs(&base, Crs::needs_wkt), payload_saves_wkt(&base));

        for (crs, expected) in [(wkt_crs, true), (plain_custom, false)] {
            let cases: Vec<(&str, Box<dyn FnOnce(&mut Project)>)> = vec![
                ("project.coordinate_system", Box::new(move |p| p.coordinate_system = Some(crs))),
                (
                    "project.gp_env.projected",
                    Box::new(move |p| p.gp_env.projected = Some(super::super::ProjectedCells { crs, cell_size: None })),
                ),
                ("project.workspaces[0].crs", Box::new(move |p| p.workspaces[0].crs = Some(crs))),
                ("project.tables[0].dataset.crs", Box::new(move |p| p.tables[0].dataset.crs = Some(crs))),
                ("project.tables[0].dataset.held_in", Box::new(move |p| p.tables[0].dataset.held_in = crs)),
                ("project.maps[0].layers[0].dataset.crs", Box::new(move |p| p.maps[0].layers[0].dataset.crs = Some(crs))),
                ("project.maps[0].layers[0].dataset.held_in", Box::new(move |p| p.maps[0].layers[0].dataset.held_in = crs)),
                (
                    "project.maps[0].layers[0].source.shapefile_crs",
                    Box::new(move |p| p.maps[0].layers[0].source.as_mut().unwrap().shapefile_crs = Some(crs)),
                ),
                (
                    "project.offline_areas[0].data.layers[0].dataset.crs",
                    Box::new(move |p| p.offline_areas[0].data.layers[0].dataset.crs = Some(crs)),
                ),
                (
                    "project.offline_areas[0].data.layers[0].dataset.held_in",
                    Box::new(move |p| p.offline_areas[0].data.layers[0].dataset.held_in = crs),
                ),
                (
                    "project.offline_areas[0].data.layers[0].source.shapefile_crs",
                    Box::new(move |p| p.offline_areas[0].data.layers[0].source.as_mut().unwrap().shapefile_crs = Some(crs)),
                ),
            ];
            for (name, apply) in cases {
                let mut p = populated_project();
                apply(&mut p);
                assert_eq!(project_any_saved_crs(&p, Crs::needs_wkt), expected, "{name}");
                assert_eq!(project_any_saved_crs(&p, Crs::needs_wkt), payload_saves_wkt(&p), "{name}");
                assert_eq!(p.required_capabilities().contains(&"crs-wkt"), expected, "{name}");
            }

            // Windowed layers omit held_in when serialized, so held_in alone must not trigger crs-wkt.
            let mut p = populated_project();
            p.maps[0].layers[0].dataset.windowed = true;
            p.maps[0].layers[0].dataset.held_in = crs;
            assert!(!project_any_saved_crs(&p, Crs::needs_wkt));
            assert_eq!(project_any_saved_crs(&p, Crs::needs_wkt), payload_saves_wkt(&p));

            // Standalone Map::any_saved_crs / Layer::any_saved_crs agree with saves_wkt and bytes helpers.
            let mut p = populated_project();
            p.maps[0].layers[0].dataset.crs = Some(crs);
            let map = &p.maps[0];
            let layer = &map.layers[0];
            assert_eq!(map.any_saved_crs(Crs::needs_wkt), expected);
            assert_eq!(map.any_saved_crs(Crs::needs_wkt), rustgis_data::raster::crs::saves_wkt(map));
            assert_eq!(layer.any_saved_crs(Crs::needs_wkt), expected);
            assert_eq!(layer.any_saved_crs(Crs::needs_wkt), rustgis_data::raster::crs::saves_wkt(layer));
            let map_doc = json_bytes(&map_file_bytes(map).unwrap());
            let layer_doc = json_bytes(&layer_file_bytes(layer).unwrap());
            assert_eq!(map_doc.get("requires").and_then(|v| v.as_array()).is_some_and(|a| a.iter().any(|x| x == "crs-wkt")), expected);
            assert_eq!(layer_doc.get("requires").and_then(|v| v.as_array()).is_some_and(|a| a.iter().any(|x| x == "crs-wkt")), expected);
        }
    }
}

#[cfg(test)]
mod north_svg_kind_tests {
    use super::*;
    use serde_json::json;

    /// `layout.addElement` reads `kind` exactly: only `"northArrow"` is an arrow that needs the capability.
    #[test]
    fn only_the_exact_kind_northarrow_asks_for_the_svg_capability() {
        assert!(adds_with_svg(&json!({"kind": "northArrow", "svg": "<svg/>"})));
        assert!(!adds_with_svg(&json!({"kind": "NorthArrow", "svg": "<svg/>"})));
        assert!(!adds_with_svg(&json!({"kind": " northArrow", "svg": "<svg/>"})));
        assert!(!adds_with_svg(&json!({"kind": "northArrow"})));
    }

    /// `commands_capabilities` decodes an inline zipped layout once across all capability
    /// predicates, preserves detection for valid inline documents, deduplicates output, and bounds
    /// total inflated bytes with `OpenedReads`.
    #[test]
    fn commands_capabilities_decodes_inline_zip_once_and_bounds_budget() {
        use base64::Engine;

        let mut layout =
            Project::from_json(include_str!("../../../schema/fixtures/layout_extent_indicators.rgis")).unwrap().layouts.remove(0);
        layout.day_first_date = true;
        let layout_text = serde_json::to_string(&layout).unwrap();
        let zip = rustgis_data::zip::write(&[("template.rgis".to_string(), layout_text.into_bytes())]).unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(zip);
        let params = json!({"data": data});

        INLINE_DECODE_COUNT.with(|c| c.set(0));
        let caps = commands_capabilities([("report.existingTemplate", &params), ("report.existingTemplate", &params)]);
        assert_eq!(
            INLINE_DECODE_COUNT.with(Cell::get),
            1,
            "identical inline ZIP must decode once across all predicates and repeated steps"
        );
        assert!(caps.contains(&"layout-day-first-date"), "{caps:?}");
        assert!(caps.contains(&"layout-extent-indicators"), "{caps:?}");

        // Duplicate table-export-order inputs stay deduplicated.
        let export_params = json!({"layer": "Cities", "sort": "name", "limit": 5});
        let export_caps = commands_capabilities([("share.exportTable", &export_params), ("share.exportTable", &export_params)]);
        assert_eq!(export_caps.iter().filter(|&&c| c == "table-export-order").count(), 1, "{export_caps:?}");

        // Multiple distinct inline ZIPs exceeding the walk budget stop decoding and fall back to all capabilities.
        let padded = |tag: &str| {
            let mut copy = layout.clone();
            copy.name = format!("{tag}-{}", "x".repeat(4000));
            let text = serde_json::to_string(&copy).unwrap();
            let zip = rustgis_data::zip::write(&[("template.rgis".to_string(), text.into_bytes())]).unwrap();
            json!({"data": base64::engine::general_purpose::STANDARD.encode(zip)})
        };
        let p1 = padded("first");
        let p2 = padded("second");
        let p3 = padded("third");
        let reads = OpenedReads::with_budget(5000);
        INLINE_DECODE_COUNT.with(|c| c.set(0));
        let capped = commands_capabilities_at(
            [("report.existingTemplate", &p1), ("report.existingTemplate", &p2), ("report.existingTemplate", &p3)],
            0,
            &reads,
        );
        assert!(INLINE_DECODE_COUNT.with(Cell::get) <= 2, "budget must stop decoding once exhausted");
        assert_eq!(capped.len(), super::super::CAPABILITIES.len(), "exhausted budget requires all capabilities conservatively");

        // Multi-member ZIP charges every inflated matching member against the walk budget.
        let small = serde_json::to_string(&layout).unwrap();
        let extra = "y".repeat(4500);
        let multi_zip =
            rustgis_data::zip::write(&[("a.rgis".to_string(), small.clone().into_bytes()), ("b.rgismap".to_string(), extra.into_bytes())])
                .unwrap();
        let multi_params = json!({"data": base64::engine::general_purpose::STANDARD.encode(multi_zip)});
        let multi_reads = OpenedReads::with_budget(small.len() as u64 + 6000);
        let _ = commands_capabilities_at([("report.existingTemplate", &multi_params)], 0, &multi_reads);
        assert!(
            multi_reads.bytes.get() >= small.len() as u64 + 4500,
            "all inflated ZIP members must be charged: {}",
            multi_reads.bytes.get()
        );

        // Oversized inline presentation data over the walk budget marks the walk exhausted conservatively.
        let big_presentation = json!({"data": "A".repeat(400)});
        let tiny_reads = OpenedReads::with_budget(200);
        let pres_caps = commands_capabilities_at([("presentation.import", &big_presentation)], 0, &tiny_reads);
        assert_eq!(
            pres_caps.len(),
            super::super::CAPABILITIES.len(),
            "oversized presentation.import data must exhaust walk conservatively"
        );

        // Damaged ZIPs (bad CRC/payload or truncated "PK" prefix) require nothing and never exhaust the walk.
        let mut bad_crc_zip = rustgis_data::zip::write(&[("template.rgis".to_string(), small.into_bytes())]).unwrap();
        let payload_offset = 30 + "template.rgis".len() + 4;
        if let Some(byte) = bad_crc_zip.get_mut(payload_offset) {
            *byte ^= 0xFF;
        }
        assert!(rustgis_data::zip::read(&bad_crc_zip).is_err(), "fixture must be a damaged ZIP");
        let bad_crc_params = json!({"data": base64::engine::general_purpose::STANDARD.encode(&bad_crc_zip)});
        assert!(commands_capabilities([("report.existingTemplate", &bad_crc_params)]).is_empty(), "damaged ZIP must not exhaust walk");
        let pk_prefix = json!({"data": "UEs="});
        assert!(commands_capabilities([("presentation.import", &pk_prefix)]).is_empty(), "truncated PK must not exhaust walk");

        // Padded base64 whose decoded size fits the remaining budget is inspected instead of rejected.
        let padded_style = json!({"data": "W10gIA=="});
        let five_byte_reads = OpenedReads::with_budget(5);
        assert!(
            commands_capabilities_at([("style.add", &padded_style)], 0, &five_byte_reads).is_empty(),
            "4-byte padded base64 must fit a 5-byte remaining budget"
        );
    }
}
