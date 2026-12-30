//! Plugin tools in the Tools pane: each enabled plugin's tools join the external tools
//! (under "Plugins ›" toolboxes) and run in the plugin's module with their layers as GeoJSON
//! and their files as base64.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use rustgis_analysis::{Inputs, Output, OutputLayer, ParamKind, ParamSpec, ToolResult, ToolSpec};
use rustgis_data::exchange;
use serde_json::{Map, Value, json};

use crate::manifest::is_layer_kind;
use crate::{Host, Plugin, split_id};

/// The key plugin tools are registered under.
pub const SOURCE: &str = "plugins";

/// The most features a tool may return.
const MAX_FEATURES: usize = 5_000_000;

/// The largest file a `file` parameter hands a tool. The request carries it as base64 (a third
/// larger), and the module's copy of the request and the file it decodes from it must fit in
/// its memory (`runtime::MAX_MEMORY`) beside whatever else the tool holds.
pub const MAX_FILE: usize = 64 * 1024 * 1024;

/// Adds plugin tools to the geoprocessing tools. Cheap: the list is built when first needed.
pub fn register() {
    rustgis_analysis::register_external(SOURCE, specs, run);
}

/// Rebuilds the tool list the next time it's needed (a plugin was loaded, removed or toggled).
pub(crate) fn reload() {
    rustgis_analysis::reload_external_of(SOURCE);
    let _ = rustgis_analysis::external_tools_of(SOURCE);
}

/// A `'static` copy of `s`, shared, so reloading the list doesn't leak another copy of every
/// string.
fn leak(s: impl Into<String>) -> &'static str {
    static STRINGS: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let s = s.into();
    let Ok(mut set) = STRINGS.lock() else { return Box::leak(s.into_boxed_str()) };
    let set = set.get_or_insert_with(Default::default);
    if let Some(&have) = set.get(s.as_str()) {
        return have;
    }
    let new: &'static str = Box::leak(s.into_boxed_str());
    set.insert(new);
    new
}

pub(crate) fn kind(decl: &crate::manifest::ParamDecl) -> ParamKind {
    match decl.kind.as_str() {
        "layer" => ParamKind::Layer,
        "vectorLayer" => ParamKind::VectorLayer,
        "polygonLayer" => ParamKind::PolygonLayer,
        "pointLayer" => ParamKind::PointLayer,
        "lineLayer" => ParamKind::LineLayer,
        "field" => ParamKind::Field,
        "numericField" => ParamKind::NumericField,
        "number" => ParamKind::Number,
        "choice" => {
            let choices: Vec<&'static str> = decl.choices.iter().map(|c| leak(c.as_str())).collect();
            ParamKind::Choice(Box::leak(choices.into_boxed_slice()))
        }
        "bool" => ParamKind::Bool,
        // To the engine all three name something on disk: a run with one needs file access.
        "file" | "folder" => ParamKind::Path,
        _ => ParamKind::Text,
    }
}

/// A tool's parameters, made once per package (the list is rebuilt whenever a plugin is loaded
/// or toggled, and the slices are leaked like the rest of a tool spec).
fn params_of(sha256: &str, t: &crate::manifest::ToolDecl) -> &'static [ParamSpec] {
    static MADE: Mutex<Option<std::collections::HashMap<String, &'static [ParamSpec]>>> = Mutex::new(None);
    let key = format!("{sha256}/{}", t.id);
    if let Ok(m) = MADE.lock()
        && let Some(have) = m.as_ref().and_then(|m| m.get(&key))
    {
        return have;
    }
    let params: Vec<ParamSpec> = t
        .params
        .iter()
        .map(|d| ParamSpec {
            name: leak(d.name.as_str()),
            label: leak(d.label.as_str()),
            kind: kind(d),
            required: d.required,
            // A `save` default only names the picker's file: no run writes a file nobody chose.
            default: d.default.as_ref().filter(|_| d.mode != crate::manifest::FileMode::Save).map(|v| leak(v.to_string())).unwrap_or(""),
            help: leak(help_of(d)),
        })
        .collect();
    let made: &'static [ParamSpec] = Box::leak(params.into_boxed_slice());
    if let Ok(mut m) = MADE.lock() {
        m.get_or_insert_with(Default::default).insert(key, made);
    }
    made
}

/// A parameter's help as its tool's schema gives it: for a layer parameter with a `crs`, led by
/// the system its features are given in, so the Assistant and MCP see it (#1934).
fn help_of(d: &crate::manifest::ParamDecl) -> String {
    match d.asked_crs().ok().and_then(rustgis_data::asked_crs::Asked::describe) {
        Some(crs) if d.help.trim().is_empty() => format!("The tool is given its features in {crs}."),
        Some(crs) => format!("The tool is given its features in {crs}. {}", d.help),
        None => d.help.clone(),
    }
}

/// Verifies that a separately captured analysis specification belongs to this exact load's
/// manifest. The interned parameter owner is shared with registry publication and preparation;
/// no policy layer reconstructs defaults or accepts an id/hash as schema equality.
pub fn matches_pinned(plugin: &Arc<crate::Plugin>, spec: &ToolSpec) -> Result<(), String> {
    if !crate::is_current(plugin) {
        return Err("the plugin was disabled, updated or removed before its schema was pinned".into());
    }
    let (owner, id) = crate::split_id(spec.id).ok_or("not a plugin tool id")?;
    if owner != plugin.manifest.id {
        return Err("the tool belongs to another plugin".into());
    }
    let decl = plugin.manifest.tools.iter().find(|t| t.id == id).ok_or("the pinned plugin has no such tool")?;
    let toolbox = if decl.toolbox.trim().is_empty() { &plugin.manifest.name } else { &decl.toolbox };
    if spec.name != decl.name
        || spec.summary != decl.summary
        || spec.toolbox != format!("Plugins › {toolbox}")
        || !std::ptr::eq(spec.params, params_of(&plugin.sha256, decl))
    {
        return Err("the plugin tool's schema or display metadata changed before it was pinned".into());
    }
    Ok(())
}

fn specs() -> Vec<ToolSpec> {
    let mut out = Vec::new();
    for p in crate::list().into_iter().filter(|p| p.enabled) {
        let m = &p.manifest;
        for t in &m.tools {
            let params = params_of(&p.sha256, t);
            let toolbox = if t.toolbox.trim().is_empty() { &m.name } else { &t.toolbox };
            out.push(ToolSpec {
                id: leak(crate::command_id(&m.id, &t.id)),
                name: leak(t.name.as_str()),
                toolbox: leak(format!("Plugins › {toolbox}")),
                summary: leak(t.summary.as_str()),
                params,
                run: rustgis_analysis::external_placeholder,
            });
        }
    }
    out
}

/// A tool run's link to whoever started it, from another thread: it stops the run, and shows
/// the last line the tool logged or reported as progress.
#[derive(Default)]
pub struct Control {
    cancelled: AtomicBool,
    last: Mutex<Option<String>>,
}

impl Control {
    /// Stops the run: a process plugin's program is stopped, and the run fails as cancelled.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// The last line the tool logged or reported as progress.
    pub fn last_log(&self) -> Option<String> {
        self.last.lock().ok().and_then(|l| l.clone())
    }
}

/// Collects what the tool logs, for the run's messages.
struct Messages<'a> {
    lines: Vec<String>,
    control: &'a Control,
}

impl Host for Messages<'_> {
    fn call(&mut self, op: &str, _: &Value) -> Result<Value, String> {
        Err(format!("tools can't use '{op}': they work on the layers they're given"))
    }
    fn log(&mut self, text: &str) {
        if self.lines.len() < 200 {
            self.lines.push(text.to_string());
        }
        self.progress(text);
    }
    fn progress(&mut self, text: &str) {
        if let Ok(mut last) = self.control.last.lock() {
            *last = Some(text.chars().take(300).collect());
        }
    }
    fn cancelled(&self) -> bool {
        // An analysis caller carries its cancellation through the existing data progress probe.
        self.control.is_cancelled() || rustgis_data::progress::check().is_err()
    }
}

/// Keep each requested spelling in the request, but count the resolved dataset only once.
#[derive(Default)]
struct InputFields {
    counted: HashSet<*const rustgis_data::Dataset>,
    changes: rustgis_data::io::FieldRenames,
    /// The layers whose polygons lie on the left of their rings, and how many of the rings sent
    /// would be read as another side, or couldn't be checked.
    left_rings: Vec<(String, usize)>,
    unchecked_rings: Vec<(String, usize)>,
    /// The datasets whose rings were looked at (not `counted`, which is the field names').
    looked_at: HashSet<*const rustgis_data::Dataset>,
}

/// The rings among the `rows` of `ds` that would be read as another side once its source's
/// statement that its polygons lie on the left of their rings is gone (#1354): GeoJSON doesn't say
/// it. A layer held in a projected system is looked at in longitude/latitude, as its rings are read.
/// The scan also counts the rings it couldn't check, with a place that can't be converted to
/// longitude/latitude.
///
/// # Errors
///
/// When the run is cancelled ([`rustgis_data::progress`]), the layer's system can't be converted,
/// or there isn't enough memory for a ring's longitude/latitude copy
/// ([`rustgis_data::RingSideStop::OutOfMemory`]).
pub fn rings_losing_side(ds: &rustgis_data::Dataset, rows: impl IntoIterator<Item = usize>) -> Result<rustgis_data::RingSideScan, String> {
    // A local engineering drawing has no poles.
    if !ds.ring_side_scan_applies() {
        return Ok(rustgis_data::RingSideScan::default());
    }
    // Vertices between looks at Cancel; a ring counts as 4096 more, so small rings add up too.
    const PACE: usize = 1 << 22;
    let (mut work, mut buf) = (PACE, Vec::new());
    let mut pace = |added: usize| {
        work = work.saturating_add(added);
        if work >= PACE {
            work = 0;
            rustgis_data::progress::check().is_err()
        } else {
            false
        }
    };
    let scan = ds.ring_side_scan(rows, rustgis_data::RingSideRule::PerRing, &mut buf, &mut pace);
    match scan.stop {
        None => Ok(scan),
        Some(rustgis_data::RingSideStop::Cancelled) => Err("cancelled".into()),
        Some(rustgis_data::RingSideStop::OutOfMemory(e)) => Err(format!("{}: not enough memory to check the rings: {e}", ds.name)),
        Some(rustgis_data::RingSideStop::Unconverted { held, why }) => {
            Err(format!("{}: its system ({}) can't be converted: {why}", ds.name, held.label()))
        }
    }
}

impl InputFields {
    /// Counts the rings among the `rows` of the layer `name` (all of them when empty) that would
    /// be read as another side once its source's statement that its polygons lie on the left of
    /// their rings is gone (#1354): the GeoJSON a tool is given doesn't say it. A layer held in a
    /// projected system is looked at in longitude/latitude, as its rings are read.
    fn count_left_rings(&mut self, name: &str, ds: &rustgis_data::Dataset, rows: &[usize]) -> Result<(), String> {
        if !ds.ring_side_scan_applies() || !self.looked_at.insert(std::ptr::from_ref(ds)) {
            return Ok(());
        }
        let all = 0..if rows.is_empty() { ds.features.len() } else { 0 };
        let scan = rings_losing_side(ds, rows.iter().copied().chain(all))?;
        if scan.changing > 0 {
            self.left_rings.push((name.to_string(), scan.changing));
        }
        if scan.unchecked > 0 {
            self.unchecked_rings.push((name.to_string(), scan.unchecked));
        }
        Ok(())
    }

    /// The one notice for all the layers counted, or `None` when no ring is affected.
    fn ring_side_loss(&self) -> Option<rustgis_data::loss::LossMessage> {
        let rings: usize = self.left_rings.iter().map(|(_, n)| n).sum();
        let unchecked: usize = self.unchecked_rings.iter().map(|(_, n)| n).sum();
        if rings == 0 && unchecked == 0 {
            return None;
        }
        let listed = |list: &[(String, usize)]| list.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(", ");
        let text = if rings > 0 {
            let least = if unchecked > 0 { "at least " } else { "" };
            let apart = if unchecked > 0 {
                format!(
                    "; {unchecked} ring(s) of {} couldn't be checked: a place of theirs can't be converted to longitude/latitude",
                    listed(&self.unchecked_rings)
                )
            } else {
                String::new()
            };
            format!(
                "plugin tool input: the source of {} says its polygons lie on the left of their rings, which GeoJSON doesn't carry: {least}{rings} ring(s) going around a pole will be read as their smaller side in what the tool returns{apart}",
                listed(&self.left_rings)
            )
        } else {
            format!(
                "plugin tool input: the rings of {} couldn't be checked: {unchecked} ring(s) have a place that can't be converted to longitude/latitude, so whether they read as their smaller side is unknown",
                listed(&self.unchecked_rings)
            )
        };
        Some(rustgis_data::loss::LossMessage { code: rustgis_data::loss::LossCode::DroppedRingSide, text })
    }
}

/// Adds `fields` to the collection made from `ds`: its fields in the layer's order, under the
/// names its features' `properties` have, which a JSON object gives sorted by name (#6349).
fn add_fields(gj: &mut Value, ds: &rustgis_data::Dataset) {
    let names = rustgis_data::io::geojson_names(&ds.fields);
    let fields = ds.fields.iter().zip(names).map(|(f, name)| json!({"name": name, "type": format!("{:?}", f.ty)}));
    if let Some(o) = gj.as_object_mut() {
        o.insert("fields".into(), fields.collect());
    }
}

/// The layer `name`, given as the parameter `key`, as a GeoJSON FeatureCollection: its selected
/// features when it has a selection (tools honour a selection like the built-in ones do).
fn layer_geojson(inputs: &dyn Inputs, key: &str, name: &str, zm: exchange::Asked, fields: &mut InputFields) -> Result<Value, String> {
    // A raster's layer holds no features: given, it would reach the tool as an empty collection.
    if inputs.is_raster(name) {
        return Err(format!("'{name}' is a raster layer, and '{key}' doesn't take rasters"));
    }
    let ds = inputs.dataset(name).ok_or_else(|| format!("no layer named '{name}'"))?;
    let sel = inputs.selection(name);
    let empty = inputs.is_empty_selection(name);
    if !empty {
        fields.count_left_rings(name, ds, sel)?;
    }
    // What its heights are in, as the layer itself says it.
    let own = inputs.own_dataset(name).and_then(Result::ok).unwrap_or(ds);
    // GeoJSON is longitude/latitude, whatever system the layer holds its coordinates in; a local
    // engineering drawing, with no place there, goes in its own metres, named so (#1971).
    let mut encode = |sent: &rustgis_data::Dataset| {
        if !sent.features.is_empty() && fields.counted.insert(std::ptr::from_ref(ds)) {
            fields.changes.add_geojson(sent);
        }
        if sent.coord_crs() == rustgis_data::raster::Crs::Engineering {
            let mut gj = rustgis_data::io::to_geojson(sent);
            if let Some(o) = gj.as_object_mut() {
                o.insert("crs".into(), json!({"type": "name", "properties": {"name": "ENGINEERING"}}));
            }
            add_fields(&mut gj, sent);
            exchange::add(&mut gj, sent, own, sent.coord_crs(), zm);
            return Ok(gj);
        }
        let mut gj = rustgis_data::io::to_geojson(&*sent.in_lonlat()?);
        add_fields(&mut gj, sent);
        // Converted row for row, each keeping its measures.
        exchange::add(&mut gj, sent, own, rustgis_data::raster::Crs::LonLat, zm);
        Ok(gj)
    };
    if sel.is_empty() && !empty {
        return encode(ds);
    }
    // The selected rows as columns, sharing the parts whose every row is selected, rather than a
    // copy of them as rows beside the GeoJSON made from them (#4678).
    let selected = ds.features.subset_keeping_ids(sel, |_| Ok::<(), std::convert::Infallible>(())).map_err(|e| match e {
        rustgis_data::CopyStop::Step(never) => match never {},
        rustgis_data::CopyStop::Memory(e) => rustgis_data::error::ErrorCode::OutOfMemory
            .message(format!("'{name}': not enough memory to copy its {} selected features for the tool: {e}", sel.len())),
    })?;
    let sub = rustgis_data::Dataset {
        name: ds.name.clone(),
        geometry_type: ds.geometry_type,
        fields: ds.fields.clone(),
        features: selected,
        source: None,
        dbf_encoding: None,
        crs: None,
        crs_incomplete: false,
        zm_dropped: false,
        windowed: false,
        held_in: ds.held_in,
        // Heights above the ellipsoid are converted with x and y.
        crs_block: ds.crs_block.clone(),
        shown_in: None,
        polygon_on_left: ds.polygon_on_left,
    };
    encode(&sub)
}

/// The system the layer parameter `p` asks the layer `name` to be given in: `None` for
/// longitude/latitude as before (no `crs`, or WGS 84), so the request is the same byte for byte.
/// An error names the parameter.
fn target_crs(inputs: &dyn Inputs, p: &crate::manifest::ParamDecl, name: &str) -> Result<Option<rustgis_data::raster::Crs>, String> {
    use rustgis_data::asked_crs::Asked;
    let asked = p.asked_crs().map_err(|e| format!("{}: {e}", p.name))?;
    // WGS 84 named is the default, as no `crs` is: a local engineering drawing goes in its metres.
    if matches!(asked, Asked::Default | Asked::Epsg(rustgis_data::raster::Crs::LonLat)) {
        return Ok(None);
    }
    if inputs.is_raster(name) {
        return Err(format!("'{name}' is a raster layer, and '{}' doesn't take rasters", p.name));
    }
    let ds = inputs.dataset(name).ok_or_else(|| format!("no layer named '{name}'"))?;
    let own = || inputs.own_dataset(name).and_then(Result::ok).unwrap_or(ds);
    asked
        .resolve(name, ds.coord_crs(), || Ok(own().crs.unwrap_or(rustgis_data::raster::Crs::LonLat)), || inputs.map_crs())
        .map_err(|e| format!("{}: {e}", p.name))
}

/// A system as an error names it.
fn crs_shown(crs: Option<rustgis_data::raster::Crs>) -> String {
    match crs {
        None => "longitude/latitude".into(),
        Some(rustgis_data::raster::Crs::Engineering) => "ENGINEERING".into(),
        Some(c) => format!("EPSG:{}", c.epsg()),
    }
}

/// The layer `name`, given as the parameter `key`, as a GeoJSON FeatureCollection in `crs`, with
/// the `crs` member naming it ([`rustgis_data::asked_crs::features_in`]): its selected features
/// when it has a selection, as [`layer_geojson`] gives them. Taken from the layer as it is held
/// when that is in `crs`, exactly; else from the run's copy, through longitude/latitude.
fn layer_geojson_in(
    inputs: &dyn Inputs,
    key: &str,
    name: &str,
    crs: rustgis_data::raster::Crs,
    zm: exchange::Asked,
    fields: &mut InputFields,
) -> Result<Value, String> {
    let ds = inputs.dataset(name).ok_or_else(|| format!("no layer named '{name}'"))?;
    // The same rows as the run's copy, so a selection's rows name the same features.
    let own = inputs.own_dataset(name).and_then(Result::ok);
    let src = own.filter(|o| o.features.len() == ds.features.len() && o.coord_crs().to(crs).is_ok_and(|to| to.is_identity())).unwrap_or(ds);
    let sel = inputs.selection(name);
    let empty = inputs.is_empty_selection(name);
    if !empty {
        fields.count_left_rings(name, ds, sel)?;
    }
    let rows: Vec<usize> = if empty {
        Vec::new()
    } else if sel.is_empty() {
        (0..src.features.len()).collect()
    } else {
        sel.to_vec()
    };
    let (sent, member) = rustgis_data::asked_crs::features_in(src, &rows, Some(crs)).map_err(|e| format!("{key}: {e}"))?;
    if !sent.features.is_empty() && fields.counted.insert(std::ptr::from_ref(ds)) {
        fields.changes.add_geojson(&sent);
    }
    let mut gj = rustgis_data::io::to_geojson(&sent);
    if let (Some(m), Some(o)) = (member, gj.as_object_mut()) {
        o.insert("crs".into(), m);
    }
    add_fields(&mut gj, &sent);
    exchange::add(&mut gj, &sent, own.unwrap_or(ds), crs, zm);
    Ok(gj)
}

fn run(spec: &ToolSpec, inputs: &dyn Inputs, params: &Value) -> Result<ToolResult, String> {
    prepare(spec, inputs, params)?.run(&Control::default())
}

/// A plugin tool's run, ready to go: the plugin and the request, its layers in it. It needs
/// nothing more from the session, so it can run on another thread while the app goes on.
pub struct Job {
    pub(crate) plugin: Arc<Plugin>,
    pub(crate) name: String,
    pub(crate) request: Value,
    /// What the layers lost on their way into the request.
    pub(crate) input_losses: Vec<rustgis_data::loss::LossMessage>,
}

impl Job {
    /// Runs the tool (blocking until it ends), and reads what it returns.
    pub fn run(&self, control: &Control) -> Result<ToolResult, String> {
        if !crate::is_current(&self.plugin) {
            return Err(format!("{} changed or was disabled since this run was prepared", self.plugin.manifest.name));
        }
        let mut log = Messages { lines: Vec::new(), control };
        let reply = crate::call(&self.plugin, &mut log, &self.request, true);
        // A WebAssembly tool isn't stopped by a cancel; what it returns then is dropped.
        if control.is_cancelled() {
            return Err(format!("{}: cancelled", self.name));
        }
        let reply = reply.map_err(|e| format!("{}: {e}", self.name))?;
        let mut result = output(&reply, &self.name)?;
        result.losses.extend(self.input_losses.iter().cloned());
        log.lines.append(&mut result.messages);
        result.messages = log.lines;
        Ok(result)
    }

    /// The tool's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The request the tool is given: its parameters, and its layers and files.
    pub fn request(&self) -> &Value {
        &self.request
    }
}

/// Prepares a run of the plugin tool `spec`: its layers from `inputs` and its parameters
/// (resolved, with defaults) into the request.
pub fn prepare(spec: &ToolSpec, inputs: &dyn Inputs, params: &Value) -> Result<Job, String> {
    let (pid, tid) = split_id(spec.id).ok_or("not a plugin tool")?;
    let plugin = crate::get(pid).filter(|p| p.enabled).ok_or_else(|| format!("the plugin '{pid}' isn't loaded"))?;
    prepare_pinned(&plugin, tid, inputs, params)
}

/// Prepares the tool from this exact plugin load's manifest, without substituting a newly
/// loaded plugin with the same id. Callers pass parameters resolved against the pinned
/// schema. A stale load is refused before layers or file parameters are read.
pub fn prepare_pinned(plugin: &Arc<Plugin>, tid: &str, inputs: &dyn Inputs, params: &Value) -> Result<Job, String> {
    if !plugin.enabled {
        return Err(format!("the plugin '{}' is disabled", plugin.manifest.id));
    }
    if !crate::is_current(plugin) {
        return Err(format!("{} was updated or removed since this run was approved", plugin.manifest.name));
    }
    let decl = plugin.manifest.tools.iter().find(|t| t.id == tid).ok_or_else(|| format!("{} has no tool '{tid}'", plugin.manifest.name))?;
    let mut layers = Map::new();
    let mut fields = InputFields::default();
    // The parameter each layer was first given by, and the system it asked for.
    let mut asked: std::collections::HashMap<String, (&str, Option<rustgis_data::raster::Crs>)> = Default::default();
    for p in decl.params.iter().filter(|p| is_layer_kind(&p.kind)) {
        let Some(name) = params.get(&p.name).and_then(Value::as_str).filter(|n| !n.is_empty()) else { continue };
        let target = target_crs(inputs, p, name)?;
        // A local engineering drawing is given in its own metres by default (#1971), as it is
        // when that is asked for.
        let given = target.or_else(|| {
            inputs.dataset(name).map(rustgis_data::Dataset::coord_crs).filter(|&c| c == rustgis_data::raster::Crs::Engineering)
        });
        // One layer, however its name is spelt (layers are found ignoring case), in one system.
        let key = name.to_ascii_lowercase();
        if let Some((first, had)) = asked.get(&key)
            && *had != given
        {
            return Err(format!(
                "'{first}' and '{}' both give the layer '{name}' but ask for it in different coordinate systems ({} and {}); give one of them another layer",
                p.name,
                crs_shown(*had),
                crs_shown(given)
            ));
        }
        asked.entry(key).or_insert((p.name.as_str(), given));
        if layers.contains_key(name) {
            continue;
        }
        // Sent once for all the parameters that name it: with what any of them asks for.
        let mut zm = exchange::Asked::default();
        for q in decl.params.iter().filter(|q| is_layer_kind(&q.kind) && params.get(&q.name).and_then(Value::as_str) == Some(name)) {
            zm.measures |= q.measures;
            zm.vertical |= q.vertical_crs;
        }
        let gj = match target {
            None => layer_geojson(inputs, &p.name, name, zm, &mut fields)?,
            Some(crs) => layer_geojson_in(inputs, &p.name, name, crs, zm, &mut fields)?,
        };
        layers.insert(name.to_string(), gj);
    }
    let request = request(decl, params, layers)?;
    let ring_side = fields.ring_side_loss();
    let renames =
        fields.changes.geojson_note(&decl.name).and_then(|n| n.loss.map(|code| rustgis_data::loss::LossMessage { code, text: n.text }));
    let input_losses = renames.into_iter().chain(ring_side).collect();
    Ok(Job { name: decl.name.clone(), plugin: plugin.clone(), request, input_losses })
}

/// The request running the tool `decl`: its parameters and layers, and its files beside them
/// (`files`, by parameter), the parameters keeping only the files' names. A `folder` parameter,
/// and a `file` one in `path` or `save` mode, keeps the full path instead, and nothing is read.
pub(crate) fn request(decl: &crate::manifest::ToolDecl, params: &Value, layers: Map<String, Value>) -> Result<Value, String> {
    let mut params = params.clone();
    let mut files = Map::new();
    for p in decl.params.iter().filter(|p| matches!(p.kind.as_str(), "file" | "folder")) {
        // A path empty or only spaces names nothing, as a command's dialog fields
        // ([`command_paths`]). Any other is taken as given: spaces may start or end a file's name,
        // and the checks on files to write (`map_inputs`) saw it as given.
        if let Some(o) = params.as_object_mut().filter(|o| o.get(&p.name).and_then(Value::as_str).is_some_and(|t| t.trim().is_empty())) {
            o.remove(&p.name);
            continue;
        }
        let Some(v) = params.get(&p.name).filter(|v| !v.is_null()) else { continue };
        let want = match p.mode {
            _ if p.kind == "folder" => Some(Want::Folder),
            crate::manifest::FileMode::Path => Some(Want::File),
            crate::manifest::FileMode::Save => Some(Want::NewFile),
            crate::manifest::FileMode::Contents => None,
        };
        if let Some(want) = want {
            params[&p.name] = Value::String(full_path(v, want).map_err(|e| format!("{}: {e}", p.label))?);
            continue;
        }
        let file = file_input(v).map_err(|e| format!("{}: {e}", p.label))?;
        params[&p.name] = file["name"].clone();
        files.insert(p.name.clone(), file);
    }
    let mut request =
        json!({"abi": crate::manifest::ABI, "kind": "tool", "id": decl.id, "params": params, "layers": layers, "lang": crate::language()});
    if !files.is_empty() {
        request["files"] = Value::Object(files);
    }
    Ok(request)
}

/// A command's `params` with the full path of each `folder` field and each `file` field in `save`
/// mode of its dialog (`m.commands[].form`, `form`) that they give, checked as a tool's are: the
/// folder must be there, and so must the folder of a file to write. Nothing is read or made. A
/// path empty or only spaces is taken out, as the dialog sends none; any other is taken as given,
/// as spaces may start or end a file's name. A field left out or `null` is left as it is; an error
/// names the field by its label, in the interface language (#3382).
pub fn command_paths(m: &crate::manifest::Manifest, form: &[crate::manifest::ParamDecl], params: &Value) -> Result<Value, String> {
    let mut params = params.clone();
    let Some(given) = params.as_object_mut() else { return Ok(params) };
    for p in form.iter().filter(|p| p.kind == "folder" || (p.kind == "file" && p.mode == crate::manifest::FileMode::Save)) {
        if given.get(&p.name).and_then(Value::as_str).is_some_and(|t| t.trim().is_empty()) {
            given.remove(&p.name);
            continue;
        }
        let Some(v) = given.get(&p.name).filter(|v| !v.is_null()) else { continue };
        let want = if p.kind == "folder" { Want::Folder } else { Want::NewFile };
        let full = full_path(v, want).map_err(|e| format!("{}: {e}", m.translate(&crate::language(), &p.label)))?;
        given.insert(p.name.clone(), Value::String(full));
    }
    Ok(params)
}

/// What a `file` parameter's value names, as `{"name", "data"}` with the contents in base64. The
/// value is a path (the desktop and the command line), or a file the user picked in the
/// browser, which has no paths: already `{"name", "data"}`.
fn file_input(v: &Value) -> Result<Value, String> {
    use base64::Engine;
    if let Some(data) = v.get("data") {
        let data = data.as_str().ok_or("the file's data must be base64 text")?;
        if !is_base64(data) {
            return Err("the file's data must be base64 text".into());
        }
        // The decoded size, exactly, without decoding it.
        let padding = data.bytes().rev().take_while(|&c| c == b'=').count();
        if (data.len() / 4 * 3).saturating_sub(padding) > MAX_FILE {
            return Err(too_big());
        }
        let name = v.get("name").and_then(Value::as_str).map(base_name).filter(|n| !n.is_empty()).unwrap_or("file");
        return Ok(json!({"name": name, "data": data}));
    }
    let path = v.as_str().ok_or("give a file path")?;
    let bytes = read_file(path)?;
    Ok(json!({"name": base_name(path), "data": base64::engine::general_purpose::STANDARD.encode(bytes)}))
}

/// What a path parameter must name.
#[derive(Clone, Copy)]
enum Want {
    File,
    Folder,
    /// A file to write: its folder must be there, and it needn't be.
    NewFile,
}

/// The full path a parameter names, checked against `want`; nothing is read. A relative path is
/// made full here, as the plugin's program runs in its own folder.
#[cfg(not(target_arch = "wasm32"))]
fn full_path(v: &Value, want: Want) -> Result<String, String> {
    let path = v.as_str().ok_or(match want {
        Want::Folder => "give a folder path",
        _ => "give a file path",
    })?;
    if path.contains('\0') {
        return Err("a path can't hold a NUL character".into());
    }
    let full = std::path::absolute(path).map_err(|e| format!("{path}: {e}"))?;
    let found = std::fs::metadata(&full);
    match (want, found) {
        // An input must be there; why it can't be looked at is said as the system says it.
        (Want::File | Want::Folder, Err(e)) => return Err(format!("{path}: {e}")),
        (Want::File, Ok(m)) if !m.is_file() => return Err(format!("{path} is not a file")),
        (Want::Folder, Ok(m)) if !m.is_dir() => return Err(format!("{path} is not a folder")),
        (Want::NewFile, found) => {
            // `absolute` keeps a trailing separator, which names a folder.
            if path.ends_with(std::path::is_separator) || found.as_ref().is_ok_and(|m| !m.is_file()) {
                return Err(format!("{path} is not a file"));
            }
            // A link to a file that isn't there would write that file, under another name than
            // the one given, which the checks for files named twice or read can't see.
            if found.is_err() && std::fs::symlink_metadata(&full).is_ok() {
                return Err(format!("{path} is a link to a file that isn't there"));
            }
            if !full.parent().is_some_and(std::path::Path::is_dir) {
                return Err(format!("{path}: its folder doesn't exist"));
            }
        }
        _ => {}
    }
    full.into_os_string().into_string().map_err(|_| format!("{path}: the path isn't valid Unicode"))
}

/// Process plugins, the only ones with path parameters, don't run in the browser.
#[cfg(target_arch = "wasm32")]
fn full_path(_: &Value, _: Want) -> Result<String, String> {
    Err("the browser has no file paths to give a plugin".into())
}

/// Whether `s` is standard, padded base64 (checked without decoding it).
fn is_base64(s: &str) -> bool {
    let b = s.as_bytes();
    let body = b.strip_suffix(b"==").or_else(|| b.strip_suffix(b"=")).unwrap_or(b);
    b.len().is_multiple_of(4) && body.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'+' || *c == b'/')
}

fn too_big() -> String {
    format!("the file is larger than {} MB", MAX_FILE / (1024 * 1024))
}

/// The last part of a path, `/` or `\` separated.
fn base_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

#[cfg(not(target_arch = "wasm32"))]
fn read_file(path: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let f = std::fs::File::open(path).map_err(|e| format!("{path}: {e}"))?;
    if !f.metadata().map_err(|e| format!("{path}: {e}"))?.is_file() {
        return Err(format!("{path} is not a file"));
    }
    // Read one byte past the limit, so a file that grew since it was picked is still caught.
    let mut bytes = Vec::new();
    f.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes).map_err(|e| format!("{path}: {e}"))?;
    if bytes.len() > MAX_FILE {
        return Err(too_big());
    }
    Ok(bytes)
}

#[cfg(target_arch = "wasm32")]
fn read_file(path: &str) -> Result<Vec<u8>, String> {
    Err(format!("{path}: the browser can't read a file by its path; pick it with Browse"))
}

/// A plugin tool's `file` or `folder` parameter, which says what picker to open (none for a
/// parameter that isn't a plugin's).
pub fn path_param(tool: &str, param: &str) -> Option<crate::manifest::ParamDecl> {
    let (pid, tid) = split_id(tool)?;
    let plugin = crate::get(pid)?;
    let decl = plugin.manifest.tools.iter().find(|t| t.id == tid)?;
    decl.params.iter().find(|p| p.name == param && matches!(p.kind.as_str(), "file" | "folder")).cloned()
}

/// Reads a dataset a tool returned: `{"name": "...", "geojson": {FeatureCollection}}`.
fn dataset(v: &Value, fallback: &str) -> Result<(rustgis_data::Dataset, rustgis_data::ReadReport), String> {
    let name = v.get("name").and_then(Value::as_str).filter(|n| !n.trim().is_empty()).unwrap_or(fallback);
    let gj = v.get("geojson").ok_or_else(|| format!("{name}: an output has no 'geojson'"))?;
    if gj.get("features").and_then(Value::as_array).is_some_and(|f| f.len() > MAX_FEATURES) {
        return Err(format!("{name}: too many features"));
    }
    exchange::read(gj, name).map_err(|e| format!("{name}: {e}"))
}

/// Formats a group of notices collected across one or more outputs (identified by output index)
/// into a single notice with output count, names, and distinct details.
fn format_grouped_notice(tool: &str, entries: &[(usize, String, String)]) -> String {
    const SHOWN: usize = 3;
    if let [(_, name, detail)] = entries {
        return format!("{name}: {detail}");
    }
    let mut outputs: Vec<(usize, &str)> = Vec::new();
    for (idx, name, _) in entries {
        if !outputs.iter().any(|(seen, _)| seen == idx) {
            outputs.push((*idx, name.as_str()));
        }
    }
    let mut details: Vec<&str> = Vec::new();
    for (_, _, d) in entries {
        if !details.contains(&d.as_str()) {
            details.push(d.as_str());
        }
    }
    let detail_text = if details.len() <= SHOWN {
        details.join("; ")
    } else {
        format!("{}; and {} more", details[..SHOWN].join("; "), details.len() - SHOWN)
    };
    if let [(_, only)] = outputs.as_slice() {
        format!("{only}: {} notices: {detail_text}", entries.len())
    } else {
        let listed = if outputs.len() <= SHOWN {
            outputs.iter().map(|(_, n)| *n).collect::<Vec<_>>().join(", ")
        } else {
            let first = outputs[..SHOWN].iter().map(|(_, n)| *n).collect::<Vec<_>>().join(", ");
            format!("{first}, and {} more", outputs.len() - SHOWN)
        };
        format!("{tool}: {} outputs ({listed}): {detail_text}", outputs.len())
    }
}

/// Turns a tool's reply into a result: new `layers` and `tables`, or a `selection`
/// (`{"layer": name, "rows": [...]}`), with `messages`.
fn output(reply: &Value, tool: &str) -> Result<ToolResult, String> {
    let mut messages: Vec<String> = reply
        .get("messages")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).take(200).map(str::to_string).collect())
        .unwrap_or_default();
    if let Some(sel) = reply.get("selection") {
        let layer = sel.get("layer").and_then(Value::as_str).ok_or("a selection names no layer")?.to_string();
        let rows: Vec<usize> = sel
            .get("rows")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_u64).filter_map(|r| usize::try_from(r).ok()).collect())
            .unwrap_or_default();
        return Ok(ToolResult { findings: None, losses: Vec::new(), output: Output::Selection { layer, rows }, messages });
    }
    let mut outs = Vec::new();
    let mut grouped_losses: Vec<(rustgis_data::loss::LossCode, Vec<(usize, String, String)>)> = Vec::new();
    let mut grouped_plain: Vec<(String, Vec<(usize, String, String)>)> = Vec::new();
    let mut output_idx = 0usize;
    let mut push_report = |idx: usize, name: &str, report: rustgis_data::ReadReport| {
        for note in report.messages {
            match note.loss {
                Some(code) => {
                    if let Some((_, entries)) = grouped_losses.iter_mut().find(|(c, _)| *c == code) {
                        entries.push((idx, name.to_string(), note.text));
                    } else {
                        grouped_losses.push((code, vec![(idx, name.to_string(), note.text)]));
                    }
                }
                None => {
                    if let Some((_, entries)) = grouped_plain.iter_mut().find(|(t, _)| *t == note.text) {
                        entries.push((idx, name.to_string(), note.text));
                    } else {
                        let key = note.text.clone();
                        grouped_plain.push((key, vec![(idx, name.to_string(), note.text)]));
                    }
                }
            }
        }
    };
    for v in reply.get("layers").and_then(Value::as_array).into_iter().flatten().take(64) {
        let (ds, report) = dataset(v, tool)?;
        push_report(output_idx, &ds.name, report);
        output_idx += 1;
        outs.push(OutputLayer::Vector(ds));
    }
    for v in reply.get("tables").and_then(Value::as_array).into_iter().flatten().take(64) {
        let (ds, report) = dataset(v, tool)?;
        push_report(output_idx, &ds.name, report);
        output_idx += 1;
        outs.push(OutputLayer::Table(ds));
    }
    let losses = grouped_losses
        .into_iter()
        .map(|(code, entries)| rustgis_data::loss::LossMessage { code, text: format_grouped_notice(tool, &entries) })
        .collect();
    for (_, entries) in grouped_plain {
        messages.push(format_grouped_notice(tool, &entries));
    }
    Ok(ToolResult { findings: None, losses, output: Output::Layers(outs), messages })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::raster::Crs;
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};

    /// A tool is given a layer's measures and vertical system when a parameter asks for them (#1969),
    /// in either way its features are given, and what it returns is read with both.
    #[test]
    fn a_tool_is_given_measures_and_the_vertical_system_it_asks_for() {
        use rustgis_data::crs_block::CrsBlock;
        use rustgis_data::{Shape, Zm, ZmDrops};
        struct Wells(Dataset, Vec<usize>);
        impl Inputs for Wells {
            fn dataset(&self, _: &str) -> Option<&Dataset> {
                Some(&self.0)
            }
            fn selection(&self, _: &str) -> &[usize] {
                &self.1
            }
        }
        let mut ds = Dataset::new("Wells", GeometryType::Point, vec![]);
        for m in [7.0, 8.0] {
            let point = Geometry::Point(Coord::new(11.5, 48.7));
            ds.push(Some(point.clone()), vec![]);
            let shape = Shape::with_zm(point, Zm::new(Some(vec![100.0]), Some(vec![m])).unwrap()).unwrap();
            ds.features.set_shape(ds.features.len() - 1, Some(shape), &mut ZmDrops::default());
        }
        ds.record_vertical(CrsBlock::of_epsg(5773));
        let both = exchange::Asked { measures: true, vertical: true };
        for (picked, first) in [(vec![], 7.0), (vec![1], 8.0)] {
            let wells = Wells(ds.clone(), picked);
            let whole = layer_geojson(&wells, "input", "Wells", both, &mut Default::default()).unwrap();
            let moved = layer_geojson_in(&wells, "input", "Wells", Crs::Epsg(32632), both, &mut Default::default()).unwrap();
            for gj in [whole, moved] {
                assert_eq!((&gj["features"][0]["measures"], &gj["verticalCrs"]["code"]), (&json!([first]), &json!("EPSG:5773")));
                let result = output(&json!({"layers": [{"name": "out", "geojson": gj}]}), "Tool").unwrap();
                assert!(result.losses.is_empty(), "{:?}", result.losses);
                let Output::Layers(layers) = result.output else { panic!("a layer") };
                let [OutputLayer::Vector(out)] = layers.as_slice() else { panic!("one layer") };
                assert_eq!(out.crs_block, ds.crs_block);
                assert_eq!(out.features.zm(0).as_deref().and_then(Zm::m), Some([first].as_slice()));
            }
            let plain = layer_geojson(&wells, "input", "Wells", Default::default(), &mut Default::default()).unwrap();
            assert!(plain.get("verticalCrs").is_none() && plain["features"][0].get("measures").is_none());
        }
    }

    /// Heights above the ellipsoid of another datum reach a tool above WGS 84's with the longitude/latitude
    /// they are given in, whole or as a selection: 550.378 m above CH1903+'s are 600 m in Bern.
    #[test]
    fn heights_above_the_ellipsoid_reach_a_tool_converted() {
        use rustgis_data::crs_block::CrsBlock;
        use rustgis_data::{Shape, Zm, ZmDrops};
        struct Gps(Dataset, Vec<usize>);
        impl Inputs for Gps {
            fn dataset(&self, _: &str) -> Option<&Dataset> {
                Some(&self.0)
            }
            fn selection(&self, _: &str) -> &[usize] {
                &self.1
            }
        }
        let mut ds = Dataset::new("gps", GeometryType::Point, vec![]);
        let bern = Geometry::Point(Coord::new(7.438_632_495, 46.951_082_877));
        ds.push(Some(bern.clone()), vec![]);
        let shape = Shape::with_zm(bern, Zm::new(Some(vec![600.0]), None).unwrap()).unwrap();
        ds.features.set_shape(0, Some(shape), &mut ZmDrops::default());
        ds.record_vertical(Some(CrsBlock::ellipsoidal()));
        ds.hold_in(Crs::Epsg(2056)).unwrap();
        let asked = exchange::Asked { measures: false, vertical: true };
        for picked in [vec![], vec![0]] {
            let gps = Gps(ds.clone(), picked);
            let whole = layer_geojson(&gps, "input", "gps", asked, &mut Default::default()).unwrap();
            let own = layer_geojson_in(&gps, "input", "gps", Crs::Epsg(2056), asked, &mut Default::default()).unwrap();
            for (gj, height) in [(whole, 600.0), (own, 550.377863)] {
                assert_eq!(gj["verticalCrs"], "ellipsoidal");
                let z = gj["features"][0]["geometry"]["coordinates"][2].as_f64().unwrap();
                assert!((z - height).abs() < 1e-5, "{z}");
            }
        }
    }

    /// A plugin tool is given a layer held in another system in longitude/latitude, as GeoJSON is,
    /// whole or as its selection.
    #[test]
    fn a_held_layer_reaches_a_tool_in_longitude_latitude() {
        struct Held(Dataset, Vec<usize>);
        impl Inputs for Held {
            fn dataset(&self, l: &str) -> Option<&Dataset> {
                (l == "Wells").then_some(&self.0)
            }
            fn selection(&self, _: &str) -> &[usize] {
                &self.1
            }
        }
        let mut ds = Dataset::new("Wells", GeometryType::Point, vec![]);
        ds.push(Some(Geometry::Point(Coord::new(11.5, 48.7))), vec![]);
        ds.push(Some(Geometry::Point(Coord::new(11.6, 48.8))), vec![]);
        ds.hold_in(Crs::Epsg(32632)).unwrap();
        let near = |v: &Value, lon: f64, lat: f64| {
            let c = &v["geometry"]["coordinates"];
            (c[0].as_f64().unwrap() - lon).abs() < 1e-9 && (c[1].as_f64().unwrap() - lat).abs() < 1e-9
        };
        let whole = layer_geojson(&Held(ds.clone(), vec![]), "input", "Wells", Default::default(), &mut Default::default()).unwrap();
        let f = whole["features"].as_array().unwrap();
        assert_eq!(f.len(), 2);
        assert!(near(&f[0], 11.5, 48.7) && near(&f[1], 11.6, 48.8), "{whole}");
        let picked = layer_geojson(&Held(ds, vec![1]), "input", "Wells", Default::default(), &mut Default::default()).unwrap();
        let f = picked["features"].as_array().unwrap();
        assert_eq!(f.len(), 1);
        assert!(near(&f[0], 11.6, 48.8), "{picked}");
    }

    /// A raster layer named where a plugin tool takes a layer is refused, as a raster, rather than
    /// given to it as an empty collection (#4242).
    #[test]
    fn a_raster_layer_is_refused_where_a_plugin_tool_takes_a_layer() {
        struct Raster(Dataset);
        impl Inputs for Raster {
            fn dataset(&self, l: &str) -> Option<&Dataset> {
                (l == "dem").then_some(&self.0)
            }
            fn selection(&self, _: &str) -> &[usize] {
                &[]
            }
            fn is_raster(&self, l: &str) -> bool {
                l == "dem"
            }
        }
        // As the map holds a raster's layer: no rows, no geometry.
        let inputs = Raster(Dataset::new("dem", GeometryType::None, vec![]));
        let refused = layer_geojson(&inputs, "zones", "dem", Default::default(), &mut Default::default()).unwrap_err();
        assert_eq!(refused, "'dem' is a raster layer, and 'zones' doesn't take rasters");
    }

    /// GeoJSON loss notices from plugin tool outputs (layers and tables) reach `ToolResult.losses`
    /// grouped as one notice per `LossCode` across all outputs (with count and layer names), while
    /// clean outputs emit none.
    #[test]
    fn plugin_tool_output_propagates_geojson_loss_notices_and_stays_clean_when_lossless() {
        let clean = json!({
            "layers": [{
                "name": "Clean",
                "geojson": {
                    "type": "FeatureCollection",
                    "features": [
                        {"type": "Feature", "properties": {"a": 1}, "geometry": {"type": "Point", "coordinates": [10.0, 50.0]}},
                        {"type": "Feature", "properties": {"a": 2}, "geometry": {"type": "Point", "coordinates": [11.0, 51.0, 30.0]}}
                    ]
                }
            }],
            "tables": [{
                "name": "CleanTable",
                "geojson": {
                    "type": "FeatureCollection",
                    "features": [{"type": "Feature", "properties": {"b": 2}, "geometry": null}]
                }
            }]
        });
        let res = output(&clean, "demo").unwrap();
        assert!(res.losses.is_empty(), "clean output must have no losses: {:?}", res.losses);
        assert!(res.messages.is_empty(), "clean output must have no messages: {:?}", res.messages);

        // Single lossy output keeps its direct layer-prefixed message.
        let single = json!({
            "layers": [{
                "name": "Solo",
                "geojson": {
                    "type": "FeatureCollection",
                    "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [10.0, 50.0, 100.0, 7.0]}}]
                }
            }]
        });
        let res = output(&single, "demo").unwrap();
        assert_eq!(res.losses.len(), 1, "{:?}", res.losses);
        assert_eq!(res.losses[0].code, rustgis_data::loss::LossCode::DroppedZm);
        assert!(res.losses[0].text.starts_with("Solo: "), "{:?}", res.losses[0].text);
        assert!(res.messages.is_empty(), "classified losses belong in losses only: {:?}", res.messages);

        // Multiple outputs sharing a loss kind emit one grouped notice per LossCode with count and names.
        let point_3d = |name: &str, crs: Option<&str>| {
            let mut fc = json!({
                "type": "FeatureCollection",
                "features": [{"type": "Feature", "properties": {"name": name}, "geometry": {"type": "Point", "coordinates": [10.0, 50.0, 1200.0, 7.0]}}]
            });
            if let Some(crs) = crs {
                fc["crs"] = json!({"type": "name", "properties": {"name": crs}});
            }
            json!({"name": name, "geojson": fc})
        };
        let lossy = json!({
            "layers": [
                point_3d("Peaks", Some("urn:ogc:def:crs:CUSTOM::999")),
                point_3d("Ridges", None),
                point_3d("Valleys", None),
                point_3d("Passes", None),
            ],
            "tables": [{
                "name": "Summary",
                "geojson": {
                    "type": "FeatureCollection",
                    "crs": {"type": "name", "properties": {"name": "urn:ogc:def:crs:CUSTOM::888"}},
                    "features": [{"type": "Feature", "properties": {"n": 1}, "geometry": null}]
                }
            }]
        });
        let res = output(&lossy, "demo").unwrap();
        assert_eq!(res.losses.len(), 2, "must emit exactly one LossMessage per LossCode: {:?}", res.losses);
        let zm = res.losses.iter().find(|l| l.code == rustgis_data::loss::LossCode::DroppedZm).expect("DroppedZm loss");
        assert!(
            zm.text.contains("4 outputs (Peaks, Ridges, Valleys, and 1 more)"),
            "expected grouped count and layer names for DroppedZm, got: {}",
            zm.text
        );
        let crs = res.losses.iter().find(|l| l.code == rustgis_data::loss::LossCode::AssumedCrs).expect("AssumedCrs loss");
        assert!(
            crs.text.contains("2 outputs (Peaks, Summary)") && crs.text.contains("CUSTOM::999") && crs.text.contains("CUSTOM::888"),
            "expected grouped count, output names, and both distinct CRS details for AssumedCrs, got: {}",
            crs.text
        );
        assert!(res.messages.is_empty(), "classified losses belong in losses only: {:?}", res.messages);

        // Unnamed outputs share the fallback tool name, but each output is still counted accurately.
        let unnamed = json!({
            "layers": [
                {"geojson": {"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [10.0, 50.0, 1.0, 7.0]}}]}},
                {"geojson": {"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [11.0, 51.0, 2.0, 7.0]}}]}},
                point_3d("Peaks", None),
            ]
        });
        let res = output(&unnamed, "demo").unwrap();
        assert_eq!(res.losses.len(), 1, "{:?}", res.losses);
        assert!(
            res.losses[0].text.contains("3 outputs (demo, demo, Peaks)"),
            "two unnamed outputs plus Peaks must count as 3 outputs, got: {}",
            res.losses[0].text
        );

        // Plain (unclassified) GeoJSON notes (e.g. IAU planetocentric CRS) are grouped across outputs too.
        let mars_layer = |name: &str| {
            json!({
                "name": name,
                "geojson": {
                    "type": "FeatureCollection",
                    "crs": {"type": "name", "properties": {"name": "urn:ogc:def:crs:IAU_2015::49900"}},
                    "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [10.0, 20.0]}}]
                }
            })
        };
        let plain = json!({
            "layers": [mars_layer("MarsA"), mars_layer("MarsB"), mars_layer("MarsC")]
        });
        let res = output(&plain, "demo").unwrap();
        assert!(res.losses.is_empty(), "IAU planetocentric note is plain, not a loss: {:?}", res.losses);
        assert_eq!(res.messages.len(), 1, "identical plain notes across outputs must group into 1 message: {:?}", res.messages);
        assert!(
            res.messages[0].contains("3 outputs (MarsA, MarsB, MarsC)") && res.messages[0].contains("IAU_2015::49900"),
            "expected grouped plain note with count and output names, got: {}",
            res.messages[0]
        );
    }

    #[test]
    fn layer_geojson_honors_explicitly_empty_selection() {
        struct EmptyScopeInputs {
            ds: rustgis_data::Dataset,
            empty: bool,
        }
        impl Inputs for EmptyScopeInputs {
            fn dataset(&self, layer: &str) -> Option<&rustgis_data::Dataset> {
                (layer == "A").then_some(&self.ds)
            }
            fn selection(&self, _layer: &str) -> &[usize] {
                &[]
            }
            fn is_empty_selection(&self, layer: &str) -> bool {
                self.empty && layer == "A"
            }
        }
        let mut ds = rustgis_data::Dataset::new("A", rustgis_data::GeometryType::Polygon, vec![]);
        // A polygon ring looping around the north pole with polygon_on_left=true.
        ds.polygon_on_left = true;
        ds.push_next(
            Some(rustgis_data::Geometry::Polygon(vec![vec![vec![
                rustgis_data::Coord::new(0.0, 80.0),
                rustgis_data::Coord::new(120.0, 80.0),
                rustgis_data::Coord::new(-120.0, 80.0),
                rustgis_data::Coord::new(0.0, 80.0),
            ]]])),
            vec![],
        );

        let inputs = EmptyScopeInputs { ds, empty: true };
        let mut fields = InputFields::default();
        let gj = layer_geojson(&inputs, "layer", "A", Default::default(), &mut fields).unwrap();
        assert_eq!(gj["features"].as_array().map(Vec::len), Some(0));
        assert!(fields.ring_side_loss().is_none());

        let mut fields_in = InputFields::default();
        let gj_in = layer_geojson_in(&inputs, "layer", "A", rustgis_data::raster::Crs::LonLat, Default::default(), &mut fields_in).unwrap();
        assert_eq!(gj_in["features"].as_array().map(Vec::len), Some(0));
        assert!(fields_in.ring_side_loss().is_none());
    }

    /// A ring with a place that can't be converted is counted apart, and a layer in a system that
    /// can't be converted is refused rather than read as longitude/latitude (#5990).
    #[test]
    fn rings_losing_side_counts_unchecked_rings_and_refuses_a_system_it_cant_convert() {
        let cap: Vec<Coord> = [0.0, -90.0, 180.0, 90.0, 0.0].iter().map(|x| Coord::new(*x, 80.0)).collect();
        let bad: Vec<Coord> =
            [(10.0, 10.0), (1000.0, 10.0), (1000.0, 1000.0), (10.0, 10.0)].iter().map(|(x, y)| Coord::new(*x, *y)).collect();
        let mut ds = Dataset::new("caps", GeometryType::Polygon, vec![]);
        ds.push(Some(Geometry::Polygon(vec![vec![cap, bad]])), vec![]);
        ds.polygon_on_left = true;
        ds.held_in = Crs::Epsg(4269);
        let scan = rings_losing_side(&ds, 0..ds.features.len()).unwrap();
        assert_eq!((scan.changing, scan.unchecked), (1, 1));
        let mut fields = InputFields::default();
        fields.count_left_rings("caps", &ds, &[]).unwrap();
        let loss = fields.ring_side_loss().unwrap();
        assert!(loss.code == rustgis_data::loss::LossCode::DroppedRingSide, "{loss:?}");
        assert!(loss.text.contains("at least 1 ring(s)") && loss.text.contains("1 ring(s) of caps couldn't be checked"), "{}", loss.text);
        ds.held_in = Crs::Epsg(65535);
        let err = rings_losing_side(&ds, 0..ds.features.len()).unwrap_err();
        assert!(err.contains("its system (EPSG:65535) can't be converted"), "{err}");
        // A layer with no rings in an unconvertible system has nothing to check and does not fail.
        let mut empty = Dataset::new("empty", GeometryType::Polygon, vec![]);
        empty.push(None, vec![]);
        empty.push(Some(Geometry::Polygon(vec![])), vec![]);
        empty.polygon_on_left = true;
        empty.held_in = Crs::Epsg(65535);
        let empty_scan = rings_losing_side(&empty, 0..empty.features.len()).unwrap();
        assert_eq!((empty_scan.changing, empty_scan.unchecked), (0, 0));
    }
}
