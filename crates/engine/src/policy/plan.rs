use super::{
    Effect, Effects,
    decide::{self, Decision, DecisionContext},
    scope::{Owner, Scope},
};
use crate::{CommandSpec, Session};
use serde_json::{Value, json};
use std::sync::Arc;

/// Whether a parameter is the address of a file on an Earthdata data host. Walks with a list, not
/// by recursion: parameters are hostile.
fn names_host(params: &Value, is_host: fn(&str) -> bool) -> bool {
    let mut left = vec![params];
    while let Some(value) = left.pop() {
        match value {
            Value::String(text) if is_host(text) => return true,
            Value::Array(items) => left.extend(items),
            Value::Object(fields) => left.extend(fields.values()),
            _ => {}
        }
    }
    false
}

pub struct Call {
    pub(super) kind: CallKind,
    pub(super) request: String,
}
pub(super) enum CallKind {
    Command { id: String, params: Value },
    Script(String),
    Adapter { what: &'static str, effects: Effects, params: Value },
}
impl Call {
    /// Owns the raw command request for later resolution; output redactions never become execution data.
    pub fn command(id: &str, params: Value) -> Self {
        Self { kind: CallKind::Command { id: id.into(), params }, request: String::new() }
    }
    /// Uses gp.run as the canonical vehicle for the raw tool request.
    pub fn tool(tool: &str, params: Value) -> Self {
        Self::command("gp.run", json!({"tool": tool, "params": params}))
    }
    /// Owns script text for later bounded expansion by the execution parser.
    pub fn script(text: &str) -> Self {
        Self { kind: CallKind::Script(text.into()), request: String::new() }
    }
    /// Captures the trusted adapter's exact effect and destination for review.
    pub fn adapter(what: &'static str, effects: Effects, params: Value) -> Self {
        Self { kind: CallKind::Adapter { what, effects, params }, request: String::new() }
    }
    /// Binds the trusted adapter's queued request id, independently of remembered operations.
    pub fn with_request(mut self, request: &str) -> Self {
        self.request = request.into();
        self
    }
}
/// Sanitized effective selectors, for presentation only; raw targets remain private.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct ReviewDetail {
    pub operation: String,
    pub targets: Vec<String>,
    pub places: Vec<String>,
}
/// An explanation's template, and the text that goes in it.
pub type Explanation = (&'static str, Vec<(&'static str, String)>);
#[derive(Clone, Debug)]
pub struct Review {
    pub what: String,
    pub why: String,
    pub steps: Vec<String>,
    pub remember: bool,
    /// Sanitized actual targets and destinations, counted in the full-card bound.
    pub details: Vec<ReviewDetail>,
    /// Project-only edit count; presentation layers supply their own translated wording.
    pub edits: usize,
    /// Sanitized initial active/selected names, separate from execution identity.
    pub defaults: Option<(Option<String>, Vec<String>)>,
    /// Stable explanation template and sanitized substitutions for translated cards.
    pub explanation: Explanation,
    /// The same for each step that saves words as the user's (an Exclude's reason), but one that
    /// `explanation` already gives.
    pub words: Vec<Explanation>,
    /// Script line numbers and command ids needing review, for translated reason prefixes.
    pub lines: Vec<(usize, String)>,
    /// What is shown has secrets taken out (a key, a password, a `CREATE SECRET`'s options), which
    /// the request still runs with: a card says so, so the text isn't taken for all of it.
    pub secrets_hidden: bool,
}
pub(super) const MAX_NODES: usize = 1_000;
const MAX_DEPTH: usize = 4;
const MAX_REVIEW: usize = 4_096;
const MAX_PLAN_BYTES: usize = 64 * 1024;

pub(super) enum PlanError {
    TooLarge,
    Refused(String),
}

impl From<String> for PlanError {
    fn from(why: String) -> Self {
        Self::Refused(why)
    }
}

impl From<&str> for PlanError {
    fn from(why: &str) -> Self {
        Self::Refused(why.into())
    }
}

impl From<PlanError> for String {
    fn from(error: PlanError) -> Self {
        match error {
            PlanError::TooLarge => "this operation is too large to freeze for review; run it yourself or request fewer steps".into(),
            PlanError::Refused(why) => why,
        }
    }
}

/// Whether the command leaves the layers' names and the map as they are: styling and copying do.
fn keeps_names(id: &str) -> bool {
    matches!(id, "layer.color" | "layer.visibility" | "layer.symbology" | "layer.copy")
}

/// Measures serialized shape without allocating a second unbounded copy of hostile content.
fn bounded_size(value: &impl serde::Serialize, limit: usize) -> Result<usize, PlanError> {
    struct Size {
        bytes: usize,
        limit: usize,
    }
    impl std::io::Write for Size {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let size = self.bytes.saturating_add(bytes.len());
            if size > self.limit {
                return Err(std::io::Error::other("plan size bound"));
            }
            self.bytes = size;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut size = Size { bytes: 0, limit };
    match serde_json::to_writer(&mut size, value) {
        Ok(()) => {}
        // Size is the writer's only I/O failure.
        Err(error) if error.is_io() => return Err(PlanError::TooLarge),
        Err(error) => return Err(PlanError::Refused(error.to_string())),
    }
    Ok(size.bytes)
}
#[derive(Clone, PartialEq)]
pub(super) struct Plan {
    pub owner: Owner,
    pub opened: u64,
    pub map: u64,
    pub designated: Vec<LayerKey>,
    pub last_table: u32,
    pub picked: Option<(Option<u32>, Vec<u32>)>,
    pub names: Vec<(String, u32)>,
    pub sources: Vec<(LayerKey, Value)>,
    pub accounts: Value,
    pub s3: Vec<crate::render::rustgis_tiles::s3::Connection>,
    pub root: Node,
}
#[derive(Clone)]
pub(crate) struct PluginPin(pub(super) Arc<rustgis_plugins::Plugin>);
impl PluginPin {
    /// Borrows the exact plugin load already held by the pin.
    pub(crate) fn plugin(&self) -> &Arc<rustgis_plugins::Plugin> {
        &self.0
    }
}
impl PartialEq for PluginPin {
    /// Compares raw operation identity, including exact pinned loads; no digest grants consent.
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
#[derive(Clone)]
pub(crate) struct ToolPin {
    pub(super) resolved: rustgis_analysis::ResolvedTool,
    pub(super) plugin: Option<PluginPin>,
    pub(super) runner: Value,
    #[cfg(feature = "geolibre")]
    suite: Option<rustgis_geolibre::ResolvedTool>,
    #[cfg(all(feature = "geolibre", not(target_arch = "wasm32")))]
    native_runner: Option<rustgis_geolibre::runner::ResolvedRunner>,
}
impl PartialEq for ToolPin {
    /// Compares raw operation identity, including exact pinned loads; no digest grants consent.
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self.resolved.spec(), other.resolved.spec())
            && self.resolved.source() == other.resolved.source()
            && self.plugin == other.plugin
            && self.runner == other.runner
    }
}
impl ToolPin {
    /// Returns the immutable captured schema used for planning and execution.
    pub(crate) fn spec(&self) -> &'static rustgis_analysis::ToolSpec {
        self.resolved.spec()
    }
    /// Returns the immutable analysis schema/runner pair, without another name lookup.
    pub(crate) fn resolved(&self) -> &rustgis_analysis::ResolvedTool {
        &self.resolved
    }
    /// Borrows the exact plugin load already held by the pin.
    pub(crate) fn plugin(&self) -> Option<&PluginPin> {
        self.plugin.as_ref()
    }
    /// Rejects a withdrawn load or reloaded schema before a new stage begins.
    pub(crate) fn current(&self) -> Result<(), String> {
        if self.plugin.is_none() && !self.resolved.is_current() {
            return Err("the tool schema was reloaded since this run was approved".into());
        }
        #[cfg(feature = "geolibre")]
        if let Some(suite) = &self.suite {
            suite.check()?;
        }
        #[cfg(all(feature = "geolibre", not(target_arch = "wasm32")))]
        if let Some(runner) = &self.native_runner {
            runner.check()?;
        }
        if self.plugin.as_ref().is_some_and(|p| !rustgis_plugins::is_current(&p.0)) {
            return Err("the plugin was disabled, updated or removed since this run was approved".into());
        }
        if let Some(pin) = &self.plugin {
            rustgis_plugins::tools::matches_pinned(&pin.0, self.spec())?;
        }
        if self.resolved.source() == Some("geolibre") && self.runner != crate::cmd::gp::geolibre_status() {
            return Err("the GeoLibre runner changed since this run was approved".into());
        }
        Ok(())
    }
    /// Executes the captured runner, including the pinned native suite path and manifest metadata.
    pub(crate) fn run(
        &self,
        inputs: &dyn rustgis_analysis::Inputs,
        params: &Value,
        control: &Arc<rustgis_analysis::control::Control>,
        live: &dyn Fn() -> Result<(), String>,
    ) -> Result<rustgis_analysis::ToolResult, String> {
        self.current()?;
        live()?;
        #[cfg(all(feature = "geolibre", not(target_arch = "wasm32")))]
        if let Some(suite) = &self.suite {
            let runner = self.native_runner.as_ref().ok_or("the GeoLibre runner isn't installed")?;
            return rustgis_analysis::run_under(self.spec().name, control, || {
                rustgis_geolibre::run_pinned(suite, inputs, params, runner, live)
            });
        }
        rustgis_analysis::run_resolved(self.resolved(), inputs, params, control)
    }
    /// Builds browser argv from captured suite metadata after checking its load.
    #[cfg(feature = "geolibre")]
    pub(crate) fn prepare_suite(&self, inputs: &dyn rustgis_analysis::Inputs, params: &Value) -> Result<rustgis_geolibre::Job, String> {
        self.current()?;
        self.suite.as_ref().ok_or("not a pinned GeoLibre tool")?.prepare(inputs, params)
    }
    /// Resolves once, pairing plugin schema with its exact manifest owner before inputs are read.
    pub(super) fn resolve(name: &str) -> Result<Self, String> {
        let resolved = rustgis_analysis::resolve_published(name).ok_or_else(|| {
            rustgis_data::error::ErrorCode::UnknownTool.message(format!(
                "no tool '{}' is published{}; locate or reload external tools from the native app first",
                crate::project_log::log_identifier(name),
                rustgis_analysis::tool_suggestions(name)
            ))
        })?;
        let plugin = if resolved.source() == Some(rustgis_plugins::tools::SOURCE) {
            let (id, _) = rustgis_plugins::split_id(resolved.spec().id).ok_or("invalid plugin tool id")?;
            Some(PluginPin(rustgis_plugins::get(id).filter(|p| p.enabled).ok_or("the plugin is disabled or no longer loaded")?))
        } else {
            None
        };
        if let Some(pin) = &plugin {
            rustgis_plugins::tools::matches_pinned(&pin.0, resolved.spec())?;
        }
        let runner = if resolved.source() == Some("geolibre") { crate::cmd::gp::geolibre_status() } else { Value::Null };
        #[cfg(all(feature = "geolibre", not(target_arch = "wasm32")))]
        let native_runner =
            if resolved.source() == Some("geolibre") { rustgis_geolibre::runner::ResolvedRunner::capture().ok() } else { None };
        #[cfg(feature = "geolibre")]
        let suite =
            if resolved.source() == Some("geolibre") { Some(rustgis_geolibre::ResolvedTool::capture(resolved.spec())?) } else { None };
        Ok(Self {
            resolved,
            plugin,
            runner,
            #[cfg(feature = "geolibre")]
            suite,
            #[cfg(all(feature = "geolibre", not(target_arch = "wasm32")))]
            native_runner,
        })
    }
}
#[derive(Clone)]
pub(super) enum Op {
    Command(CommandSpec),
    Plugin(rustgis_plugins::PluginCommand, PluginPin),
    Tool(ToolPin),
    Adapter(&'static str),
}
impl PartialEq for Op {
    /// Compares raw operation identity, including exact pinned loads; no digest grants consent.
    fn eq(&self, o: &Self) -> bool {
        match (self, o) {
            (Self::Command(a), Self::Command(b)) => {
                a.id == b.id
                    && a.label == b.label
                    && a.location == b.location
                    && a.shortcut == b.shortcut
                    && a.params == b.params
                    && a.mutates == b.mutates
                    && a.effects == b.effects
                    && match (a.inputs, b.inputs) {
                        (Some(a), Some(b)) => std::ptr::fn_addr_eq(a, b),
                        (None, None) => true,
                        _ => false,
                    }
                    && match (a.transition, b.transition) {
                        (Some(a), Some(b)) => std::ptr::fn_addr_eq(a, b),
                        (None, None) => true,
                        _ => false,
                    }
                    && a.run.same(b.run)
                    && std::ptr::fn_addr_eq(a.enabled, b.enabled)
            }
            (Self::Plugin(a, p), Self::Plugin(b, q)) => a.decl.id == b.decl.id && p == q,
            (Self::Tool(a), Self::Tool(b)) => a == b,
            (Self::Adapter(a), Self::Adapter(b)) => a == b,
            _ => false,
        }
    }
}
#[derive(Clone, PartialEq)]
pub(super) struct Wire {
    pub key: String,
    pub from: Vec<OutputRef>,
}
#[derive(Clone, PartialEq)]
pub(super) enum OutputRef {
    ExistingLayer(LayerKey),
    ExistingTable(u32),
    Node(u16),
}
#[derive(Clone, PartialEq)]
pub(crate) struct Node {
    pub(super) context: u64,
    pub(super) line: Option<usize>,
    pub(super) op: Op,
    pub(super) params: Value,
    pub(super) effects: Effects,
    pub(super) targets: Vec<Target>,
    pub(super) places: Vec<Value>,
    pub(super) file_places: Option<Vec<std::path::PathBuf>>,
    /// The file the call names ([`crate::cmd::Inputs::file_given`]).
    pub(super) file_given: Option<std::path::PathBuf>,
    /// A file the call reads whole ([`crate::cmd::Inputs::file_read`]); its open guard binds it,
    /// but it does not affect the decision or its message.
    pub(super) file_read: Option<std::path::PathBuf>,
    /// The call writes the file it names: the others in `file_places` are what it reads, not that
    /// file's own parts.
    pub(super) file_written: bool,
    /// Why `file_places` is `None` ([`crate::cmd::Inputs::unlisted`]).
    pub(super) unlisted: crate::cmd::Unlisted,
    pub(super) display: ReviewDetail,
    pub(super) children: Vec<Node>,
    pub(super) item: Option<(&'static str, String, bool, Value)>,
    pub(super) generated: bool,
    pub(super) number: u16,
    pub(super) wires: Vec<Wire>,
    pub(super) graph_output: bool,
    pub(super) fixed_tool: Option<ToolPin>,
    pub(super) auth: Option<Arc<super::scope::RuntimeAccounts>>,
    /// Set by its review and admission ([`super::decide::open_guard`]).
    pub(super) open_guard: OpenGuard,
}
/// The guard a node's run opens its files under, fixed when it is admitted (#4005): a file then
/// swapped for a link into RustGIS's own folders is refused as it is opened, even where a later
/// check (a read's landing) would find it there and run it unguarded. It isn't part of what is
/// planned or approved: nodes compare equal whatever it holds.
#[derive(Clone, Default)]
pub(crate) struct OpenGuard(pub(super) Option<rustgis_data::open_guard::Guard>);
impl PartialEq for OpenGuard {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
/// An in-memory layer incarnation qualified by its owning map; numeric ids repeat across maps.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct LayerKey {
    pub map: u64,
    pub id: u32,
    pub instance: u64,
}
impl LayerKey {
    /// Qualifies a layer with its owning map and in-memory incarnation.
    pub fn of(map: &rustgis_map::Map, layer: &rustgis_map::Layer) -> Self {
        Self { map: map.instance_id(), id: layer.id, instance: layer.instance_id() }
    }
    /// Finds that exact incarnation without consulting the active map or a name.
    pub fn get(self, s: &Session) -> Option<&rustgis_map::Layer> {
        s.project
            .maps
            .iter()
            .find(|m| m.instance_id() == self.map)
            .and_then(|m| m.layer(self.id))
            .filter(|l| l.instance_id() == self.instance)
    }
}
#[derive(Clone, PartialEq)]
pub(super) enum Target {
    Default {
        active: Option<LayerKey>,
        selected: Vec<LayerKey>,
    },
    Layer {
        key: LayerKey,
        source: Option<Value>,
    },
    Table {
        id: u32,
        source: Option<Value>,
    },
    MadeLayer {
        map: u64,
        name: String,
    },
    MadeTable(String),
    /// A name a tool looks up as a layer of the map, then as a table.
    MadeDataset {
        map: u64,
        name: String,
    },
    ProducedDataset {
        producer: u16,
        map: u64,
        name: String,
    },
    Map(u64),
    LayerInMap {
        map: u64,
        id: u32,
        instance: u64,
        source: Option<Value>,
    },
    TimeSources(Vec<(u64, u32, String)>),
}
impl Node {
    /// The captured operation's stable id, used for dispatch checks and sanitized review.
    pub(crate) fn id(&self) -> &str {
        match &self.op {
            Op::Command(spec) => spec.id,
            Op::Plugin(c, _) => &c.id,
            Op::Tool(pin) => pin.spec().id,
            Op::Adapter(what) => what,
        }
    }
    /// The one layer it is run on, when it names one and nothing else.
    pub(super) fn only_layer(&self) -> Option<LayerKey> {
        // Bound from a `layer` the command ignores.
        if matches!(&self.op, Op::Command(spec) if spec.inputs.is_none() && !crate::failure::reads_layer(spec)) {
            return None;
        }
        match self.targets.as_slice() {
            [Target::Layer { key, .. }] => Some(*key),
            [Target::LayerInMap { map, id, instance, .. }] => Some(LayerKey { map: *map, id: *id, instance: *instance }),
            _ => None,
        }
    }
    /// Rejects a withdrawn load or reloaded schema before a new stage begins.
    pub(crate) fn current(&self) -> Result<(), String> {
        if self.auth.as_ref().is_some_and(|a| a.restored_since()) {
            return Err("the Earthdata token remembered on this computer was read while this command ran; run it again".into());
        }
        if self.auth.as_ref().is_some_and(|a| !a.is_current()) {
            return Err("the active account changed since this operation was approved".into());
        }
        if let Some(pin) = &self.fixed_tool {
            pin.current()?;
        }
        match &self.op {
            Op::Tool(t) => t.current(),
            Op::Plugin(_, p) if !rustgis_plugins::is_current(&p.0) => Err("the plugin changed since this run was approved".into()),
            _ => Ok(()),
        }
    }
}
/// Only the changes that affect the next empty layer's destination and name. The
/// project stays untouched during review, including the layers' data and selection.
#[derive(Default)]
struct PlannedLayers {
    renamed: std::collections::BTreeSet<u32>,
    removed: std::collections::BTreeSet<u32>,
    /// New names in ASCII lowercase, and whether each is an engineering drawing.
    added: std::collections::BTreeMap<String, bool>,
    /// A new layer becomes active. An intervening step may select something else.
    last_new: Option<(usize, String)>,
}

impl PlannedLayers {
    fn occupied(&self, map: &rustgis_map::Map) -> Option<bool> {
        self.added.values().next().copied().or_else(|| {
            (map.layers.iter().any(|l| !self.removed.contains(&l.id)) || crate::cmd::holds_tile_data(map))
                .then_some(map.projection == rustgis_map::Projection::Engineering)
        })
    }

    fn original_name(&self, layer: &rustgis_map::Layer) -> bool {
        !self.renamed.contains(&layer.id) && !self.removed.contains(&layer.id)
    }
}

struct Builder<'a> {
    s: &'a Session,
    selection: crate::cmd::Selection,
    unresolved_transition: bool,
    designated: Vec<LayerKey>,
    sources: Vec<(LayerKey, Value)>,
    nodes: usize,
    bytes: usize,
    stack: Vec<(&'static str, String)>,
    strict: bool,
    auth: Option<Arc<super::scope::RuntimeAccounts>>,
    symbols: std::collections::BTreeMap<(u64, String), Target>,
    outputs: std::collections::BTreeSet<(u64, String)>,
    table_outputs: std::collections::BTreeSet<String>,
    dataset_outputs: std::collections::BTreeMap<String, (u16, u64)>,
    /// Whether the caller is an agent, for its relative paths ([`Session::given_paths`]).
    agent: bool,
    /// PostGIS connection in effect for subsequent planned steps, updated by `pg.connect` and
    /// `pg.disconnect` in strict multi-step scripts so `pg.connect` -> `pg.exportLayer` verifies.
    planned_postgis: Option<String>,
    /// Whether an empty layer inheriting the project system would be a local drawing.
    project_is_drawing: bool,
    layers_by_map: std::collections::BTreeMap<u64, PlannedLayers>,
    /// An unmodelled edit can change the active map or put a layer on another map.
    /// Only a subsequent layer.new needs this prediction.
    layer_destination_unknown: bool,
}
impl Session {
    /// Expands a bounded ordered plan and binds project/defaults, namespaces and private identities.
    pub(super) fn plan(&self, scope: &Scope, call: &Call) -> Result<Plan, PlanError> {
        let mut b = Builder {
            s: self,
            selection: crate::cmd::InputSource::input_context(self).selection(),
            unresolved_transition: false,
            designated: Vec::new(),
            sources: Vec::new(),
            nodes: 0,
            bytes: 0,
            stack: Vec::new(),
            strict: true,
            auth: None,
            symbols: Default::default(),
            outputs: Default::default(),
            table_outputs: Default::default(),
            dataset_outputs: Default::default(),
            agent: scope.kind.is_agent(),
            planned_postgis: self.postgis.clone(),
            project_is_drawing: self.project.coordinate_system == Some(rustgis_data::raster::Crs::Engineering),
            layers_by_map: Default::default(),
            layer_destination_unknown: false,
        };
        b.charge(&self.connections)?;
        let accounts = self.policy_accounts();
        b.charge(&accounts)?;
        let s3 = crate::render::rustgis_tiles::s3::connections();
        for c in &s3 {
            b.charge(&(
                &c.name,
                &c.endpoint,
                &c.region,
                &c.buckets,
                c.credentials.as_ref().map(|k| (&k.access_key_id, &k.secret_access_key, &k.session_token)),
            ))?;
        }
        let root = b.call(scope, call)?;
        /// Finds nodes whose execution depends on the initially active or selected layers.
        fn defaults(n: &Node) -> bool {
            n.targets.iter().any(|t| matches!(t, Target::Default { .. })) || n.children.iter().any(defaults)
        }
        Ok(Plan {
            owner: scope.owner.clone(),
            opened: self.opened,
            map: self.map().instance_id(),
            designated: b.designated,
            last_table: self.project.tables.iter().map(|t| t.id).max().unwrap_or(0),
            picked: defaults(&root).then(|| (self.active_layer, self.selected_layers())),
            names: self
                .selected_layers()
                .into_iter()
                .chain(self.active_layer)
                .filter_map(|id| self.map().layer(id))
                .map(|l| (l.name.clone(), l.id))
                .collect(),
            sources: b.sources,
            accounts,
            s3,
            root,
        })
    }
    /// Per-stage resolution/preflight has no approval-card size or project-size limits.
    pub(super) fn call_node(&self, scope: &Scope, call: &Call) -> Result<Node, String> {
        Builder {
            s: self,
            selection: crate::cmd::InputSource::input_context(self).selection(),
            unresolved_transition: false,
            designated: Vec::new(),
            sources: Vec::new(),
            nodes: 0,
            bytes: 0,
            stack: Vec::new(),
            strict: false,
            auth: None,
            symbols: Default::default(),
            outputs: Default::default(),
            table_outputs: Default::default(),
            dataset_outputs: Default::default(),
            agent: self.policy_agent(),
            planned_postgis: self.postgis.clone(),
            project_is_drawing: self.project.coordinate_system == Some(rustgis_data::raster::Crs::Engineering),
            layers_by_map: Default::default(),
            layer_destination_unknown: false,
        }
        .call(scope, call)
        .map_err(String::from)
    }
    /// Resolves one dispatch stage; only explicit approval planning expands automation recursively.
    pub(super) fn command_node(&self, id: &str, params: &Value) -> Result<Node, String> {
        Builder {
            s: self,
            selection: crate::cmd::InputSource::input_context(self).selection(),
            unresolved_transition: false,
            designated: Vec::new(),
            sources: Vec::new(),
            nodes: 0,
            bytes: 0,
            stack: Vec::new(),
            strict: false,
            auth: None,
            symbols: Default::default(),
            outputs: Default::default(),
            table_outputs: Default::default(),
            dataset_outputs: Default::default(),
            agent: self.policy_agent(),
            planned_postgis: self.postgis.clone(),
            project_is_drawing: self.project.coordinate_system == Some(rustgis_data::raster::Crs::Engineering),
            layers_by_map: Default::default(),
            layer_destination_unknown: false,
        }
        .command(id, params, 0)
        .map_err(String::from)
    }

    #[cfg(test)]
    pub(crate) fn planned_child_places(&self, scope: &Scope, call: &Call, child: usize) -> Result<Vec<Value>, String> {
        let plan = self.plan(scope, call).map_err(String::from)?;
        Ok(plan.root.children.get(child).map(|n| n.places.clone()).unwrap_or_default())
    }

    #[cfg(test)]
    pub(crate) fn command_places(&self, id: &str, params: &Value) -> Result<Vec<Value>, String> {
        self.command_node(id, params).map(|n| n.places)
    }
    /// Resolves a single checked tool stage from its immutable runtime schema.
    pub(super) fn tool_node(&self, name: &str, params: &Value) -> Result<Node, String> {
        Builder {
            s: self,
            selection: crate::cmd::InputSource::input_context(self).selection(),
            unresolved_transition: false,
            designated: Vec::new(),
            sources: Vec::new(),
            nodes: 0,
            bytes: 0,
            stack: Vec::new(),
            strict: false,
            auth: None,
            symbols: Default::default(),
            outputs: Default::default(),
            table_outputs: Default::default(),
            dataset_outputs: Default::default(),
            agent: self.policy_agent(),
            planned_postgis: self.postgis.clone(),
            project_is_drawing: self.project.coordinate_system == Some(rustgis_data::raster::Crs::Engineering),
            layers_by_map: Default::default(),
            layer_destination_unknown: false,
        }
        .tool(name, params)
        .map_err(String::from)
    }
}
impl<'a> Builder<'a> {
    /// Borrows live project data with only previously planned scalar map transitions applied.
    fn context(&self) -> crate::cmd::InputContext<'a> {
        crate::cmd::InputContext::at(self.s, self.selection)
    }
    /// Records only actual targets/defaults as possible later default sources, never a namespace.
    fn capture_source(&mut self, key: LayerKey) -> Result<(), PlanError> {
        if !self.sources.iter().any(|(k, _)| *k == key)
            && let Some(layer) = key.get(self.s)
        {
            let source = private_source(layer);
            self.charge(&source)?;
            self.sources.push((key, source));
        }
        Ok(())
    }
    /// The same raw layer selection as the executor, qualified by map and incarnation.
    fn default_target(&mut self) -> Result<Target, PlanError> {
        let s = self.context();
        let active = s.active_layer.and_then(|id| s.map().layer(id)).map(|l| LayerKey::of(s.map(), l));
        let selected =
            s.selected_layers().into_iter().filter_map(|id| s.map().layer(id)).map(|l| LayerKey::of(s.map(), l)).collect::<Vec<_>>();
        for key in selected.iter().copied().chain(active) {
            if !self.designated.contains(&key) {
                self.designated.push(key);
            }
            self.capture_source(key)?;
        }
        Ok(Target::Default { active, selected })
    }
    /// Shares execution parsing and whole-script refusal preflight with the approval planner.
    fn call(&mut self, scope: &Scope, call: &Call) -> Result<Node, PlanError> {
        self.agent = scope.kind.is_agent();
        Ok(match &call.kind {
            CallKind::Command { id, params } => self.command(id, params, 0)?,
            CallKind::Script(script) => {
                self.charge(script)?;
                let mut node = self.adapter("script", Effects::NONE, json!({"script":script}));
                node.children = self.script(script, 0)?;
                if node.children.len() > 1
                    && node.children.iter().any(|n| n.effects.contains(Effect::History))
                    && matches!(scope.kind, super::scope::Kind::Agent { access, .. } if access != super::AgentAccess::Full)
                {
                    return Err("undo and redo run alone, so an agent takes back only its own top step".into());
                }
                node
            }
            CallKind::Adapter { what, effects, params } => {
                self.charge(params)?;
                let mut node = self.adapter(what, *effects, params.clone());
                self.bind(&mut node, params, None)?;
                node
            }
        })
    }
    /// Charges borrowed content before freezing copies, including repeatedly expanded items.
    fn charge(&mut self, value: &impl serde::Serialize) -> Result<(), PlanError> {
        if self.strict {
            self.bytes += bounded_size(value, MAX_PLAN_BYTES.saturating_sub(self.bytes))?;
        }
        Ok(())
    }
    /// Bounds expanded operations and nesting before traversing another composite.
    fn count(&mut self, depth: usize) -> Result<(), PlanError> {
        if self.strict && self.unresolved_transition {
            return Err("a later step follows a map change whose targets cannot be frozen; split the request or run it yourself".into());
        }
        self.nodes += 1;
        if self.strict && (self.nodes > MAX_NODES || depth > MAX_DEPTH) {
            return Err("this request has too many steps or nested items; ask for a smaller request".into());
        }
        Ok(())
    }
    /// Constructs a node with no implicit targets or hidden children.
    fn adapter(&self, what: &'static str, effects: Effects, params: Value) -> Node {
        Node {
            context: self.context().map().instance_id(),
            line: None,
            op: Op::Adapter(what),
            params,
            effects,
            targets: Vec::new(),
            places: Vec::new(),
            file_places: None,
            file_given: None,
            file_read: None,
            file_written: false,
            unlisted: crate::cmd::Unlisted::Unknown,
            display: ReviewDetail { operation: String::new(), targets: Vec::new(), places: Vec::new() },
            children: Vec::new(),
            item: None,
            generated: false,
            number: self.nodes as u16,
            wires: Vec::new(),
            graph_output: false,
            fixed_tool: None,
            auth: None,
            open_guard: OpenGuard::default(),
        }
    }
    /// Parses each line through the execution parser and preserves its order in the plan.
    fn script(&mut self, text: &str, depth: usize) -> Result<Vec<Node>, PlanError> {
        crate::cmd::workflows::script_commands(text)?
            .into_iter()
            .map(|(line, id, p)| {
                let mut node = self.command(&id, &p, depth + 1).map_err(|error| match error {
                    PlanError::Refused(why) => {
                        PlanError::Refused(rustgis_data::error::ErrorCode::with_context(&why, format!("line {line} ({id})")))
                    }
                    PlanError::TooLarge => error,
                })?;
                node.line = Some(line);
                Ok(node)
            })
            .collect()
    }
    /// Captures a registration or plugin command, then expands only reviewed composite vehicles.
    fn command(&mut self, id: &str, params: &Value, depth: usize) -> Result<Node, PlanError> {
        self.count(depth)?;
        self.charge(params)?;
        if id.starts_with(rustgis_plugins::PREFIX) {
            let c = rustgis_plugins::command(id).ok_or_else(|| format!("unknown command or disabled plugin command '{id}'"))?;
            let pin = PluginPin(c.plugin.clone());
            let effects =
                if c.mutates() { Effects::NONE.with(Effect::Plugin).with(Effect::Edits) } else { Effects::NONE.with(Effect::Plugin) };
            let mut n = self.adapter("plugin", effects, params.clone());
            self.layer_destination_unknown |= c.mutates();
            n.op = Op::Plugin(c, pin);
            self.bind(&mut n, params, None)?;
            return Ok(n);
        }
        let spec = *self.s.registry.get(id).ok_or_else(|| self.s.unknown_command(id))?;
        // `~` and a relative path are resolved first, so the node's effects, its bound files and
        // the access check all see the file the command will use (#3390).
        let resolved = self.s.given_paths(self.agent, id, params)?;
        let params = &*resolved;
        // Add Tile Layer, Add Service Layer and Identify WMS Layer bind a layer by name only
        // through a mask (#2530).
        let names_layers = spec.inputs.is_some() && !crate::cmd::tiles::binds_no_name(self.context().map(), spec.id, params);
        if self.strict && self.selection.names_changed && (names_layers || params.get("map").is_some()) {
            return Err(
                "a later map selector follows a rename whose namespace cannot be frozen; split the request or run it yourself".into()
            );
        }
        let effects = super::effects::command(&self.context(), &spec, params, self.primary_layer(params));
        let mut n = self.adapter("command", effects, params.clone());
        n.op = Op::Command(spec);
        self.bind(&mut n, params, None)?;
        match id {
            "gp.bufferPoint" => n.fixed_tool = Some(ToolPin::resolve("buffer")?),
            "gp.run" => {
                let tool = params
                    .get("tool")
                    .and_then(Value::as_str)
                    .ok_or_else(|| rustgis_data::error::ErrorCode::MissingParameter.message("tool is required"))?;
                n.children.push(self.tool(tool, params.get("params").unwrap_or(&Value::Null))?);
            }
            // The batch's items aren't expanded here: it declares Files and Automation, and adds
            // what its tool reaches beyond a built-in's (a plugin's code, an unreviewed runner).
            "gp.batch" => {
                let tool = params
                    .get("tool")
                    .and_then(Value::as_str)
                    .ok_or_else(|| rustgis_data::error::ErrorCode::MissingParameter.message("tool is required"))?;
                n.effects = n.effects.union(batch_tool_effects(tool)?);
            }
            "gp.spatialJoin" => n.children.push(self.tool("spatialJoin", params)?),
            "lidar.grid" => n.children.push(self.tool("lidarGrid", params)?),
            "gp.zonalStats" => n.children.push(self.tool("zonalStats", params)?),
            "script.run" if self.strict => {
                n.children = self.script(params.get("script").and_then(Value::as_str).ok_or("script is required")?, depth)?
            }
            "task.run" | "notebook.run" | "model.run" if self.strict => self.item(&mut n, id, params, depth)?,
            "project.importArcgisPro" | "project.importQgis" | "project.importGeolibre" | "map.import" => n.generated = true,
            _ => {}
        }
        // Rename changes a spelling, not the approved object's identity. Later named steps
        // resolve the new spelling to the same id, without simulating the handler's edits.
        if id == "layer.rename"
            && let Some(name) = params.get("name").and_then(Value::as_str)
        {
            let target = self.rename_target(&n)?;
            // A name past the limit is refused when it runs (#1817): the layer keeps its
            // spelling, so no later step finds it by the name given, or by part of it.
            if let Some(target) = target.filter(|_| name.trim().chars().count() <= crate::cmd::layer::MAX_LAYER_NAME) {
                let spelling = name.trim().to_string();
                let map = self.context().map();
                let planned = self.layers_by_map.get(&map.instance_id());
                if self.strict
                    && (self.symbol(&spelling).is_some_and(|other| !Self::same_layer_target(&target, other))
                        || map.layers.iter().any(|layer| {
                            layer.name.eq_ignore_ascii_case(&spelling)
                                && planned.is_none_or(|layers| layers.original_name(layer))
                                && !Self::same_layer_target(&target, &Target::Layer { key: LayerKey::of(map, layer), source: None })
                        }))
                {
                    return Err("a layer rename would share another layer's name; choose a unique name before asking for approval".into());
                }
                if self.strict {
                    self.release_layer(&target, Some(&spelling));
                }
                let target = match target {
                    Target::MadeLayer { .. } => Target::MadeLayer { map: map.instance_id(), name: spelling.clone() },
                    other => other,
                };
                self.symbols.insert((map.instance_id(), spelling.to_ascii_lowercase()), target);
            }
        }
        if self.strict {
            self.plan_layers(&n)?;
        }
        if self.strict
            && matches!(id, "layer.addData" | "layer.addDataText" | "layer.addDatabase" | "layer.addSql" | "layer.addEncodedPolyline")
            && let Some(name) = params.get("name").and_then(Value::as_str).filter(|n| !n.trim().is_empty())
        {
            self.outputs.insert((self.context().map().instance_id(), name.trim().to_ascii_lowercase()));
            self.table_outputs.insert(name.trim().to_ascii_lowercase());
        }
        if self.strict {
            if id == "pg.connect"
                && let Ok(dsn) = crate::cmd::pg::planned_connection(params)
            {
                self.planned_postgis = Some(dsn);
            } else if id == "pg.disconnect" {
                self.planned_postgis = None;
            }
        }
        if self.strict
            && let Some(transition) = spec.transition
        {
            match transition(&self.context(), params)? {
                Some(selection) => self.selection = selection,
                None => self.unresolved_transition = true,
            }
        }
        Ok(n)
    }
    /// An implicit rename follows the active layer at execution, which may be a
    /// layer the script just made. Keep the default target check at dispatch.
    fn rename_target(&self, node: &Node) -> Result<Option<Target>, PlanError> {
        if matches!(node.params.get("layer"), Some(Value::String(_) | Value::Number(_))) {
            return Ok(node.targets.iter().find(|t| matches!(t, Target::Layer { .. } | Target::MadeLayer { .. })).cloned());
        }
        let map = self.context().map().instance_id();
        if let Some((step, name)) = self.layers_by_map.get(&map).and_then(|layers| layers.last_new.as_ref()) {
            if *step + 1 == self.nodes {
                return Ok(Some(Target::MadeLayer { map, name: name.clone() }));
            }
            return Err("the active layer may have changed after layer.new; name the layer in layer.rename".into());
        }
        Ok(self.context().active_layer.map(|id| self.layer_target(id, false)))
    }

    /// Release just this layer's spelling. A second layer with the same name still
    /// occupies it. A rename keeps the layer on its map, a removal may empty the map.
    fn release_layer(&mut self, target: &Target, rename: Option<&str>) {
        match target {
            Target::Layer { key, .. } => {
                let layers = self.layers_by_map.entry(key.map).or_default();
                if rename.is_some() {
                    layers.renamed.insert(key.id);
                } else {
                    layers.removed.insert(key.id);
                }
                self.symbols.retain(|_, other| !Self::same_layer_target(target, other));
            }
            Target::MadeLayer { map, name } => {
                let key = (*map, name.to_ascii_lowercase());
                self.symbols.remove(&key);
                self.outputs.remove(&key);
                let layers = self.layers_by_map.entry(*map).or_default();
                if let Some(kind) = layers.added.remove(&key.1)
                    && let Some(new) = rename
                {
                    let name = new.to_ascii_lowercase();
                    self.outputs.insert((*map, name.clone()));
                    layers.added.insert(name, kind);
                }
            }
            _ => {}
        }
    }

    /// Predict only additions whose destination and spelling are known without reading data.
    /// A file may yield several layers, a drawing on a different map or only a table.
    fn plan_layers(&mut self, node: &Node) -> Result<(), PlanError> {
        let id = node.id();
        let params = &node.params;
        let map = self.context().map();
        let at = map.instance_id();
        let (base, drawing) = match id {
            "project.coordinateSystem" => {
                // Omitted keeps the prior system. Null or blank clears it. Review must not register a CRS.
                if let Some(crs) = params.get("crs") {
                    self.project_is_drawing = crs.as_str().is_some_and(rustgis_data::raster::Crs::names_engineering);
                }
                return Ok(());
            }
            "layer.remove" => {
                for target in &node.targets {
                    if matches!(target, Target::Default { .. }) {
                        self.layer_destination_unknown = true;
                    } else {
                        self.release_layer(target, None);
                    }
                }
                return Ok(());
            }
            "layer.new" => {
                let (_, base) = crate::cmd::items::new_layer_spec(params)?;
                let drawing = params
                    .get("crs")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map_or(self.project_is_drawing, rustgis_data::raster::Crs::names_engineering);
                (base, drawing)
            }
            "layer.addSample" => (params.get("name").and_then(Value::as_str).unwrap_or_default().to_string(), false),
            "layer.addEncodedPolyline" => {
                let name = params.get("name").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty()).unwrap_or("Polyline");
                (name.to_string(), false)
            }
            // Strict review planned each selected step in order. Keep any uncertainty
            // from those steps. A code-language notebook has no expanded children.
            "task.run" | "script.run" if !node.children.is_empty() => return Ok(()),
            // A notebook run succeeds even if its last line fails, so that line's effect on the
            // names is not certain. A failure before it leaves steps out, which the run refuses.
            "notebook.run" if node.children.last().is_some_and(|last| keeps_names(last.id())) => return Ok(()),
            // Rename was recorded above.
            "layer.rename" => return Ok(()),
            id if keeps_names(id) => return Ok(()),
            _ => {
                // A view leaves the layers alone. For other edits, including imports and
                // replacements, don't guess the result from the command's spelling.
                self.layer_destination_unknown |=
                    node.effects.iter().any(|e| matches!(e, Effect::Edits | Effect::Replaces | Effect::History));
                return Ok(());
            }
        };
        let layers = self.layers_by_map.entry(at).or_default();
        if self.layer_destination_unknown && id == "layer.new" {
            return Err("an earlier step may change the destination or name of layer.new; review it separately after that step".into());
        }
        if layers.occupied(map).is_some_and(|kind| kind != drawing) {
            if id == "layer.new" {
                self.unresolved_transition = true;
            } else {
                self.layer_destination_unknown = true;
            }
            return Ok(());
        }
        let name = crate::cmd::items::new_layer_name(&base, |candidate| {
            let key = (at, candidate.to_ascii_lowercase());
            layers.added.contains_key(&key.1)
                || self.outputs.contains(&key)
                || self.symbols.contains_key(&key)
                || map.layers.iter().any(|l| l.name.eq_ignore_ascii_case(candidate) && layers.original_name(l))
        });
        if id == "layer.new" {
            let name = name?;
            layers.last_new = Some((self.nodes, name.clone()));
            let key = (at, name.to_ascii_lowercase());
            layers.added.insert(key.1.clone(), drawing);
            // A name, even a numeric one, takes precedence over an id. Execution still
            // checks that this run actually made the layer on the approved map.
            self.outputs.insert(key.clone());
            self.symbols.insert(key, Target::MadeLayer { map: at, name });
        } else if let Ok(name) = name {
            layers.added.insert(name.to_ascii_lowercase(), drawing);
        } else {
            // Other commands need not impose layer.new's limit on their own output names.
            self.layer_destination_unknown = true;
        }
        Ok(())
    }

    /// Captures a tool without symbolic wiring.
    fn tool(&mut self, name: &str, params: &Value) -> Result<Node, PlanError> {
        self.tool_wired(name, params, Vec::new())
    }
    /// Freezes effective defaults and explicit in-run output references before binding inputs.
    fn tool_wired(&mut self, name: &str, params: &Value, wires: Vec<Wire>) -> Result<Node, PlanError> {
        self.count(0)?;
        let pin = ToolPin::resolve(name)?;
        let params = pin.resolved.resolve_params(params)?;
        self.charge(&params)?;
        let mut effects = Effects::NONE.with(Effect::Edits);
        if pin.plugin.is_some() {
            effects = effects.with(Effect::Plugin);
        }
        if matches!(pin.resolved.source(), Some("geolibre"))
            || crate::cmd::gp::reads_files(pin.spec())
            || crate::cmd::gp::writes_files(pin.spec())
        {
            effects = effects.with(Effect::Files);
        }
        if pin.resolved.source().is_some_and(|s| s != "geolibre" && s != rustgis_plugins::tools::SOURCE) {
            effects = effects.with(Effect::Unreviewed);
        }
        // Source effects follow the same whole-read decision as the executor, resolving
        // prior renames by their bound identity in fast preflight and strict review alike.
        for name in crate::cmd::gp::layer_names(Some(pin.spec()), &params) {
            if let Some(layer) = self.named_layer(name).filter(|layer| crate::cmd::gp::reads_full_source(layer, Some(pin.spec())))
                && let Some(source) = &layer.source
            {
                effects = effects.union(super::effects::source_reach(source));
            }
        }
        let mut n = self.adapter("tool", effects, params.clone());
        n.wires = wires;
        self.bind(&mut n, &params, Some(pin.spec()))?;
        if !crate::cmd::gp::writes_files(pin.spec())
            && let Some(name) = params.get("output").and_then(Value::as_str).filter(|n| !n.trim().is_empty())
        {
            self.outputs.insert((self.context().map().instance_id(), name.trim().to_ascii_lowercase()));
            self.table_outputs.insert(name.trim().to_ascii_lowercase());
            self.dataset_outputs.insert(name.trim().to_ascii_lowercase(), (n.number, self.context().map().instance_id()));
        }
        // Tool outputs can add layers even without an explicit output name.
        self.layer_destination_unknown = true;
        n.op = Op::Tool(pin);
        n.display.operation = n.id().to_string();
        Ok(n)
    }
    /// Binds the maps the picture draws and applies the same render reach as Export Map.
    fn image_inputs(&self, n: &mut Node, params: &Value) -> Result<crate::cmd::Inputs, String> {
        let context = self.context();
        let mut inputs = if n.id() == "view_map" {
            crate::cmd::layout::view_inputs(&context, params).unwrap_or_else(|| Ok(crate::cmd::tiles::render_inputs(context.map())))?
        } else {
            crate::cmd::tiles::render_inputs(context.map())
        };
        let render = inputs.reach;
        n.effects = n.effects.union(render);
        if n.id() == "snapshot"
            && let Some(path) = super::snapshot_save_path(params)
        {
            n.effects = n.effects.with(Effect::Files);
            inputs.review_places.push(crate::sources::redact(path));
            // The destination is bound either way (#4005): alone when the render reads no files,
            // and as the file the call names when its tile reads can't all be listed.
            if render.contains(Effect::Files) {
                inputs.file_given = Some(path.into());
            } else {
                inputs.file_places = Some(vec![path.into()]);
            }
        }
        Ok(inputs)
    }

    /// Binds dataset identities through executor resolvers and keeps private places separate from review.
    fn bind(&mut self, n: &mut Node, params: &Value, tool: Option<&rustgis_analysis::ToolSpec>) -> Result<(), PlanError> {
        let image = matches!(n.op, Op::Adapter("view_map" | "snapshot")).then(|| self.image_inputs(n, params));
        let reads = n.effects.iter().any(|e| matches!(e, Effect::Files | Effect::Network | Effect::Plugin));
        let session = self.s;
        if reads {
            if self.auth.is_none() {
                // The command line and Python read the remembered token only for a command that
                // needs it, and it must be read before this snapshot or the command's first
                // request changes the account and cancels it (#1626). The app reads it at launch.
                if session.saved_secrets_opted_in && names_host(params, crate::render::rustgis_tiles::earthdata::is_data_host) {
                    crate::render::rustgis_tiles::earthdata::restore();
                }
                // Likewise the Copernicus Data Space sign-in remembered on this computer.
                #[cfg(not(target_arch = "wasm32"))]
                if session.saved_secrets_opted_in && names_host(params, crate::render::rustgis_tiles::copernicus::is_data_host) {
                    crate::render::rustgis_tiles::copernicus::restore();
                }
                self.auth = Some(Arc::new(super::scope::RuntimeAccounts::capture(session)?));
            }
            n.auth = self.auth.clone();
            self.charge(&session.connections)?;
        }
        if let Some(spec) = tool {
            for p in spec.params {
                if n.wires.iter().any(|w| w.key == p.name) {
                    continue;
                }
                use rustgis_analysis::ParamKind::*;
                // Text that names the report table Inverse PCA reads (#5394) is bound as any
                // dataset it reads, looked up as the tool does; the report's JSON object names
                // nothing.
                if spec.id == "geolibre:inverse_pca" && p.name == "pca_report" {
                    if let Some(name) = params
                        .get(p.name)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|n| serde_json::from_str::<serde_json::Map<String, Value>>(n).is_err())
                    {
                        if let Some(target) = self.symbol(name) {
                            n.targets.push(self.bound_symbol(target, reads));
                        } else {
                            match crate::cmd::gp::project_input(self.context().map(), &self.s.project.tables, name, false) {
                                Some(crate::cmd::gp::ProjectInput::Layer(l)) => n.targets.push(Target::Layer {
                                    key: LayerKey::of(self.context().map(), l),
                                    source: reads.then(|| private_source(l)),
                                }),
                                Some(crate::cmd::gp::ProjectInput::Table(t)) => {
                                    n.targets.push(Target::Table { id: t.id, source: reads.then(|| json!(t.dataset.source)) })
                                }
                                // Not there yet: only what this run makes may take the name.
                                None => n.targets.push(Target::MadeDataset { map: self.context().map().instance_id(), name: name.into() }),
                            }
                        }
                    }
                    continue;
                }
                if matches!(p.kind, Layer | PolygonLayer | PointLayer | LineLayer | VectorLayer | RasterLayer | VectorLayers | RasterLayers)
                {
                    // A built-in tool's input of one layer reads its whole text as the name, so one
                    // with a `;` in it is that layer, not the two its parts may name (#5081).
                    let one =
                        !matches!(p.kind, VectorLayers | RasterLayers) && rustgis_analysis::TOOLS.iter().any(|t| std::ptr::eq(t, spec));
                    let is_whole = |name: &str| {
                        let (map, tables) = (self.context().map(), &self.s.project.tables);
                        self.symbol(name).is_some()
                            || crate::cmd::gp::project_input(map, tables, name, matches!(p.kind, RasterLayer)).is_some()
                    };
                    let names: Vec<&str> = match params.get(p.name) {
                        Some(Value::String(v)) if one && v.contains(';') && is_whole(v) => vec![v.as_str()],
                        Some(Value::String(v)) => v.split(';').map(str::trim).filter(|s| !s.is_empty()).collect(),
                        Some(Value::Array(v)) => {
                            if self.strict && v.iter().any(|v| !v.is_string()) {
                                return Err("layer inputs must be names or file paths".into());
                            }
                            v.iter().filter_map(Value::as_str).collect()
                        }
                        Some(Value::Null) | None => Vec::new(),
                        _ if self.strict => return Err("layer inputs must be names or file paths".into()),
                        _ => Vec::new(),
                    };
                    for name in names {
                        if let Some(target) = self.symbol(name) {
                            n.targets.push(self.bound_symbol(target, reads));
                        } else if matches!(p.kind, VectorLayers) && crate::cmd::gp::vector_file_input(spec, self.context().map(), name) {
                            n.places.push(json!({p.name:name}));
                        } else if let Some(input) = crate::cmd::gp::project_input(
                            self.context().map(),
                            &self.s.project.tables,
                            name,
                            matches!(p.kind, RasterLayer | RasterLayers),
                        ) {
                            match input {
                                crate::cmd::gp::ProjectInput::Layer(l) => n.targets.push(Target::Layer {
                                    key: LayerKey::of(self.context().map(), l),
                                    source: reads.then(|| private_source(l)),
                                }),
                                crate::cmd::gp::ProjectInput::Table(t) => {
                                    n.targets.push(Target::Table { id: t.id, source: reads.then(|| json!(t.dataset.source)) })
                                }
                            }
                        } else if matches!(p.kind, VectorLayers) || spec.id.starts_with("geolibre:") {
                            // These schemas explicitly accept files as well as project datasets.
                            // Keep the original path as private equality data, never a guessed layer.
                            n.places.push(json!({p.name:name}));
                        } else if let Some(&(producer, map)) = self.dataset_outputs.get(&name.to_ascii_lowercase()) {
                            n.targets.push(Target::ProducedDataset { producer, map, name: name.into() });
                        } else if self.strict && !self.outputs.contains(&(self.context().map().instance_id(), name.to_ascii_lowercase())) {
                            return Err(format!("no layer or table named '{name}' and no earlier output").into());
                        } else {
                            n.targets.push(Target::MadeLayer { map: self.context().map().instance_id(), name: name.into() });
                        }
                    }
                }
            }
        } else {
            // Image adapters consume the same map and raw tile routes as registered exports.
            // Their caller-supplied effects can add reach, but cannot remove these owner inputs.
            let selected = match &n.op {
                Op::Command(spec) => spec.inputs.map(|select| select(&self.context(), params)),
                Op::Adapter("view_map" | "snapshot") => image,
                _ => None,
            };
            let owner_selected = selected.is_some();
            if let Some(inputs) = selected {
                let inputs = match inputs {
                    Ok(inputs) => inputs,
                    Err(e) if !self.strict => {
                        let mut inputs = crate::cmd::Inputs::unresolved();
                        inputs.unlisted = crate::cmd::Unlisted::Refused(e);
                        inputs
                    }
                    Err(e) => return Err(e.into()),
                };
                if self.strict && inputs.unresolved {
                    return Err("this operation's targets cannot be resolved before reading its file; run it yourself".into());
                }
                self.charge(&(&inputs.layers, &inputs.maps, &inputs.tables, &inputs.future_layers))?;
                self.charge(&inputs.state)?;
                n.places.push(inputs.state);
                n.display.places.extend(inputs.review_places);
                if !inputs.unresolved && n.wires.is_empty() {
                    for path in inputs.file_places.iter().flatten() {
                        self.charge(&path.to_string_lossy())?;
                    }
                    n.file_places = inputs.file_places;
                }
                // Why the files aren't listed holds for an unresolved call too (its resolver's
                // refusal); a wired call's paths are known only when it runs.
                if n.wires.is_empty() {
                    n.file_given = inputs.file_given;
                    if let Some(path) = &inputs.file_read {
                        self.charge(&path.to_string_lossy())?;
                    }
                    n.file_read = inputs.file_read;
                    n.unlisted = inputs.unlisted;
                }
                let uses_default = inputs.uses_default;
                for name in inputs.future_layers {
                    if let Some(target) = self.symbol(&name) {
                        // Owner callbacks keep the same map-qualified representation after an in-run rename.
                        n.targets.push(match self.bound_symbol(target, reads) {
                            Target::Layer { key, source } => {
                                Target::LayerInMap { map: key.map, id: key.id, instance: key.instance, source }
                            }
                            other => other,
                        });
                    } else if self.outputs.contains(&(self.context().map().instance_id(), name.to_ascii_lowercase())) {
                        n.targets.push(Target::MadeLayer { map: self.context().map().instance_id(), name });
                    } else if self.strict {
                        return Err(format!("no layer '{name}' and no earlier output").into());
                    }
                }
                for id in inputs.tables {
                    let table = self.s.project.tables.iter().find(|t| t.id == id).ok_or("an input table disappeared")?;
                    n.targets.push(Target::Table { id, source: reads.then(|| json!(table.dataset.source)) });
                }
                n.targets.extend(inputs.maps.into_iter().map(Target::Map));
                for (map, id) in inputs.layers {
                    let layer = self
                        .s
                        .project
                        .maps
                        .iter()
                        .find(|m| m.instance_id() == map)
                        .and_then(|m| m.layer(id))
                        .ok_or("an input disappeared")?;
                    n.targets.push(Target::LayerInMap {
                        map,
                        id,
                        instance: layer.instance_id(),
                        source: reads.then(|| private_source(layer)),
                    });
                }
                if uses_default {
                    n.targets.push(self.default_target()?);
                }
            } else {
                if crate::cmd::layer::external_dataset_selector(n.id()) {
                    // This is a dataset/sheet inside the frozen external origin, even when empty.
                    n.places.push(json!({"dataset": params.get("layer")}));
                    n.targets.push(self.default_target()?);
                } else {
                    match params.get("layer") {
                        Some(Value::Array(v)) => {
                            // Reuse the command owner's list resolver, including hostile/null semantics.
                            match crate::cmd::layer::layer_ids(&self.context(), params) {
                                Ok(ids) => {
                                    for id in ids {
                                        n.targets.push(self.layer_target(id, reads));
                                    }
                                }
                                Err(_) => {
                                    for v in v {
                                        n.targets.push(self.layer_target_value(v, reads)?);
                                    }
                                }
                            }
                        }
                        Some(v @ (Value::String(_) | Value::Number(_))) => n.targets.push(self.layer_target_value(v, reads)?),
                        _ => n.targets.push(self.default_target()?),
                    }
                }
            }
            if !owner_selected && matches!(params.get("table"), Some(Value::String(_) | Value::Number(_))) {
                match self.s.table_index(params) {
                    Ok(i) => {
                        if let Some(t) = self.s.project.tables.get(i) {
                            n.targets.push(Target::Table { id: t.id, source: reads.then(|| json!(t.dataset.source)) });
                            // Export Table writes the resident rows through the same writer as
                            // Export Features. A table produced by this plan is not bound yet.
                            if n.id() == "share.exportTable" && n.wires.is_empty() {
                                n.file_places = crate::cmd::share::export_file_places(params);
                                for path in n.file_places.iter().flatten() {
                                    self.charge(&path.to_string_lossy())?;
                                }
                            }
                        }
                    }
                    Err(e)
                        if self.strict
                            && !params
                                .get("table")
                                .and_then(Value::as_str)
                                .is_some_and(|n| self.table_outputs.contains(&n.to_ascii_lowercase())) =>
                    {
                        return Err(e.into());
                    }
                    Err(_) => {
                        if let Some(name) = params.get("table").and_then(Value::as_str) {
                            n.targets.push(Target::MadeTable(name.into()));
                        }
                    }
                }
            }
            // The source a join names (#4161): every table and layer of that name as approved, so
            // a name that comes to mean another one is refused.
            if n.id() == "layer.addJoin"
                && let Some(name) = params.get("joinTable").and_then(Value::as_str)
            {
                if let Some(target) = self.symbol(name) {
                    n.targets.push(self.bound_symbol(target, reads));
                } else if self.table_outputs.contains(&name.to_ascii_lowercase()) {
                    n.targets.push(Target::MadeTable(name.into()));
                } else {
                    for t in self.s.project.tables.iter().filter(|t| t.dataset.name.eq_ignore_ascii_case(name)) {
                        n.targets.push(Target::Table { id: t.id, source: reads.then(|| json!(t.dataset.source)) });
                    }
                    let named = self.context().map().layers.iter().filter(|l| l.name.eq_ignore_ascii_case(name));
                    for id in named.map(|l| l.id).collect::<Vec<_>>() {
                        n.targets.push(self.layer_target(id, reads));
                    }
                }
            }
        }
        for target in &n.targets {
            match target {
                Target::Layer { key, source } => self.charge(&(key.map, key.id, key.instance, source))?,
                Target::LayerInMap { map, id, instance, source } => self.charge(&(map, id, instance, source))?,
                Target::Table { id, source } => self.charge(&(id, source))?,
                Target::Default { active, selected } => self.charge(&(
                    active.map(|k| (k.map, k.id, k.instance)),
                    selected.iter().map(|k| (k.map, k.id, k.instance)).collect::<Vec<_>>(),
                ))?,
                Target::MadeLayer { map, name } => self.charge(&(map, name))?,
                Target::MadeTable(name) => self.charge(name)?,
                Target::MadeDataset { map, name } => self.charge(&(map, name))?,
                Target::ProducedDataset { producer, map, name } => self.charge(&(producer, map, name))?,
                Target::Map(map) => self.charge(map)?,
                Target::TimeSources(sources) => self.charge(sources)?,
            }
            let key = match target {
                Target::Layer { key, .. } => Some(*key),
                Target::LayerInMap { map, id, instance, .. } => Some(LayerKey { map: *map, id: *id, instance: *instance }),
                _ => None,
            };
            if let Some(key) = key {
                self.capture_source(key)?;
            }
        }
        if !self.s.downloads_files() {
            crate::cmd::exports::refuse_url_output(n.id(), params, tool)?;
        }
        // The file an export writes is bound even where its other files can't all be listed
        // (#4005). A refusal keeps its reason: the file's place doesn't replace it.
        if !self.s.downloads_files()
            && n.file_given.is_none()
            && !matches!(n.unlisted, crate::cmd::Unlisted::Refused(_))
            && let Some((key, path)) = crate::cmd::exports::destination(n.id(), params, tool)
            && !n.wires.iter().any(|w| w.key == key)
        {
            self.charge(&path)?;
            n.file_given = Some(path.into());
        }
        n.file_written = crate::cmd::exports::destination(n.id(), params, tool)
            .is_some_and(|(_, path)| n.file_given.as_deref() == Some(std::path::Path::new(path)));
        // The archive or style file Add Tile Layer names is bound as Add Data's file is (#4005).
        // It still asks, since what it reads can't all be listed; only the file it names is checked.
        if n.id() == "map.addTiles"
            && n.wires.is_empty()
            && n.file_given.is_none()
            && let Some(path) = crate::cmd::tiles::added_file(params)
        {
            self.charge(&path.to_string_lossy())?;
            n.file_given = Some(path);
        }
        if n.id() == "locator.find" {
            let path = crate::cmd::sharing::locator_path(self.s, params)?;
            n.display.places.push(path.clone());
            n.places.push(json!({"locator":path}));
        }
        if n.id() == "pg.exportLayer" {
            if let Some(dsn) = &self.planned_postgis {
                let lower = dsn.trim().to_ascii_lowercase();
                let shown = if lower.starts_with("postgresql://") || lower.starts_with("postgres://") {
                    rustgis_data::source::pgconn::public_label(dsn)
                } else {
                    rustgis_data::source::pgconn::public_label(&format!("postgres:{dsn}"))
                }
                .ok_or_else(|| {
                    "the active PostGIS connection could not be identified for approval; connect again with pg.connect".to_string()
                })?;
                self.charge(&shown)?;
                n.display.places.push(shown.clone());
                n.places.push(json!({"postgis": shown}));
            } else {
                n.places.push(json!({"postgis": Value::Null}));
            }
        }
        if crate::cmd::time::follows_sources(n.id()) {
            n.targets.push(Target::TimeSources(
                crate::cmd::time::following_sources(self.s).into_iter().map(|(m, l, s)| (m, l, s.into())).collect(),
            ));
        }
        if reads {
            if let Some(o) = params.as_object() {
                for (k, v) in o {
                    if super::effects::PLACE_KEYS.contains(&k.as_str()) && !n.wires.iter().any(|w| &w.key == k) {
                        n.places.push(json!({k:v}));
                        if let Some(place) = v.as_str() {
                            n.display.places.push(place.to_string());
                        }
                    }
                }
            }
            // Saved definitions and live bindings are private equality data, never Review data.
            n.places.push(serde_json::to_value(&self.s.connections).map_err(|e| e.to_string())?);
        }
        n.display.operation = n.id().to_string();
        for target in &n.targets {
            match target {
                Target::Layer { .. } | Target::LayerInMap { .. } => {
                    let key = match target {
                        Target::Layer { key, .. } => *key,
                        Target::LayerInMap { map, id, instance, .. } => LayerKey { map: *map, id: *id, instance: *instance },
                        _ => continue,
                    };
                    if let Some(map) = self.s.project.maps.iter().find(|m| m.instance_id() == key.map)
                        && let Some(layer) = key.get(self.s)
                    {
                        n.display.targets.push(format!("{} / {}", map.name, layer.name));
                    }
                }
                Target::Table { id, .. } => {
                    if let Some(table) = self.s.project.tables.iter().find(|t| t.id == *id) {
                        n.display.targets.push(table.dataset.name.clone());
                    }
                }
                Target::Map(id) => {
                    if let Some(map) = self.s.project.maps.iter().find(|m| m.instance_id() == *id) {
                        n.display.targets.push(map.name.clone());
                    }
                }
                Target::MadeLayer { name, .. }
                | Target::MadeTable(name)
                | Target::MadeDataset { name, .. }
                | Target::ProducedDataset { name, .. } => n.display.targets.push(name.clone()),
                Target::TimeSources(sources) => {
                    for (map_id, layer_id, _) in sources {
                        if let Some(map) = self.s.project.maps.iter().find(|m| m.instance_id() == *map_id)
                            && let Some(layer) = map.layer(*layer_id)
                        {
                            n.display.targets.push(format!("{} / {}", map.name, layer.name));
                        }
                    }
                }
                _ => {}
            }
        }
        for value in n.display.targets.iter_mut().chain(n.display.places.iter_mut()) {
            *value = rustgis_data::diagnostics::Redacted::new(value).into_string();
        }
        n.display.targets.dedup();
        n.display.places.dedup();
        Ok(())
    }
    /// Compares proven layer identity without treating source metadata as identity.
    fn same_layer_target(a: &Target, b: &Target) -> bool {
        let key = |target: &Target| match target {
            Target::Layer { key, .. } => Some(*key),
            Target::LayerInMap { map, id, instance, .. } => Some(LayerKey { map: *map, id: *id, instance: *instance }),
            _ => None,
        };
        match (key(a), key(b)) {
            (Some(a), Some(b)) => a == b,
            _ => matches!((a, b), (Target::MadeLayer { map: a, name: an }, Target::MadeLayer { map: b, name: bn })
                if a == b && an.eq_ignore_ascii_case(bn)),
        }
    }
    /// Map-qualified planned spellings match the executor's ASCII case-insensitive lookup.
    fn symbol(&self, name: &str) -> Option<&Target> {
        self.symbols.get(&(self.context().map().instance_id(), name.to_ascii_lowercase()))
    }
    /// Literal names retain the executor's map-layer precedence; known future outputs never
    /// fall back to a same-named old layer as if they already had a source.
    fn named_layer(&self, name: &str) -> Option<&rustgis_map::Layer> {
        match self.symbol(name) {
            Some(Target::Layer { key, .. }) => key.get(self.s),
            Some(Target::LayerInMap { map, id, instance, .. }) => LayerKey { map: *map, id: *id, instance: *instance }.get(self.s),
            Some(_) => None,
            None => self.context().map().layer_by_name(name),
        }
    }
    /// Uses the execution owner's name-before-id/default selector, with prior bound renames.
    fn primary_layer(&self, params: &Value) -> Option<&rustgis_map::Layer> {
        if let Some(name) = params.get("layer").and_then(Value::as_str)
            && self.symbol(name).is_some()
        {
            return self.named_layer(name);
        }
        self.context().layer_id(params).ok().and_then(|id| self.context().map().layer(id))
    }
    /// Uses Session's real name-before-id and numeric/default selector semantics.
    fn layer_target_value(&self, value: &Value, reads: bool) -> Result<Target, PlanError> {
        if let Some(t) = value.as_str().and_then(|name| self.symbol(name)) {
            return Ok(self.bound_symbol(t, reads));
        }
        match self.context().layer_id(&json!({"layer":value})) {
            Ok(id) => Ok(self.layer_target(id, reads)),
            Err(error)
                if self.strict
                    && !value
                        .as_str()
                        .is_some_and(|n| self.outputs.contains(&(self.context().map().instance_id(), n.to_ascii_lowercase()))) =>
            {
                Err(error.into())
            }
            // An id names a layer already there: its error is the resolver's (#3509).
            Err(error) => value
                .as_str()
                .map(|n| Target::MadeLayer { map: self.context().map().instance_id(), name: n.into() })
                .ok_or_else(|| error.into()),
        }
    }
    /// An approved rename retains the original incarnation and adds its source when later read.
    fn bound_symbol(&self, target: &Target, reads: bool) -> Target {
        match target {
            Target::Layer { key, .. } => Target::Layer { key: *key, source: reads.then(|| key.get(self.s).map(private_source)).flatten() },
            other => other.clone(),
        }
    }
    /// Edit-only targets still bind map/id/incarnation; source identity is additive for external reach.
    fn layer_target(&self, id: u32, reads: bool) -> Target {
        let map = self.context().map();
        Target::Layer {
            key: LayerKey { map: map.instance_id(), id, instance: map.layer(id).map_or(0, |l| l.instance_id()) },
            source: reads.then(|| map.layer(id).map(private_source)).flatten(),
        }
    }
    /// Freezes selected task/cell/model content and provenance with bounded cycle-aware expansion.
    fn item(&mut self, n: &mut Node, id: &str, params: &Value, depth: usize) -> Result<(), PlanError> {
        let kind = id.split('.').next().unwrap_or("");
        let kind: &'static str = match kind {
            "task" => "task",
            "notebook" => "notebook",
            _ => "model",
        };
        let name = self.s.item_name(kind, params)?;
        let session = self.s;
        match kind {
            "task" => self.charge(&crate::cmd::items::task_ref(session, params)?.steps)?,
            "notebook" => {
                let nb = session.project.notebooks.get(crate::cmd::notebook::index(session, params)?).ok_or("no such notebook")?;
                for cell in &nb.cells {
                    self.charge(&(&cell.kind, &cell.source))?;
                }
            }
            _ if params.get("graph").is_none_or(Value::is_null) => {
                let model = session.project.models.iter().find(|m| m.name.eq_ignore_ascii_case(&name)).ok_or("no such model")?;
                self.charge(model)?;
            }
            _ => {}
        }
        let ad_hoc = kind == "model" && params.get("graph").is_some_and(|g| !g.is_null());
        let content = if ad_hoc {
            params.get("graph").cloned().unwrap_or(Value::Null)
        } else {
            self.s.item_content(kind, &name).ok_or("the item no longer exists")?
        };
        let trusted = ad_hoc || self.s.item_trusted(kind, &name);
        if self.stack.iter().any(|(k, n)| *k == kind && n.eq_ignore_ascii_case(&name)) {
            return Err("this request contains an item cycle".into());
        }
        self.stack.push((kind, name.clone()));
        n.item = Some((kind, name.clone(), trusted, content));
        match kind {
            "task" => {
                let t = crate::cmd::items::task_ref(self.s, params)?;
                for (i, st) in t
                    .steps
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| params.get("step").filter(|v| !v.is_null()).is_none_or(|v| v.as_u64() == Some(*i as u64)))
                {
                    if st.command.starts_with("task.") {
                        return Err(format!("step {} would run another task", i + 1).into());
                    }
                    n.children.push(self.command(&st.command, &st.params, depth + 1)?);
                }
            }
            "notebook" => {
                let i = crate::cmd::notebook::index(self.s, params)?;
                let nb = self.s.project.notebooks.get(i).ok_or("no notebook")?;
                if nb.language().is_none() {
                    for (i, c) in
                        nb.cells.iter().enumerate().filter(|(i, _)| params.get("cell").is_none_or(|v| v.as_u64() == Some(*i as u64)))
                    {
                        let _ = i;
                        if c.kind == crate::cmd::notebook::CellKind::Code {
                            n.children.extend(self.script(&c.source, depth + 1)?);
                        }
                    }
                }
            }
            _ => {
                let stored = (!ad_hoc).then(|| self.s.project.models.iter().find(|m| m.name.eq_ignore_ascii_case(&name))).flatten();
                if let Some(model) = stored.filter(|m| m.graph.is_none()) {
                    let mut outputs = Vec::new();
                    for step in &model.steps {
                        let pin = ToolPin::resolve(&step.tool)?;
                        let mut p = step.params.clone();
                        let mut wires = Vec::new();
                        if let Some(o) = p.as_object_mut() {
                            for (key, v) in o {
                                if let Some(index) = v.as_str().and_then(|t| t.strip_prefix('%')).and_then(|n| n.parse::<usize>().ok()) {
                                    let layer = pin.spec().params.iter().any(|p| p.name == key && layer_kind(p.kind));
                                    if !layer {
                                        return Err(
                                            "a model's dynamic external target cannot be shown before it runs; run the model yourself"
                                                .into(),
                                        );
                                    }
                                    let from = outputs
                                        .get(index.wrapping_sub(1))
                                        .copied()
                                        .ok_or("a model references an output that has not run")?;
                                    wires.push(Wire { key: key.clone(), from: vec![OutputRef::Node(from)] });
                                } else if dynamic(v, 0) {
                                    return Err("a model's nested dynamic target cannot be resolved for approval".into());
                                }
                            }
                        }
                        let child = self.tool_wired(&step.tool, &p, wires)?;
                        outputs.push(child.number);
                        n.children.push(child);
                    }
                } else {
                    let (_, g, _) = crate::cmd::workflows::model_graph(self.s, params)?;
                    let order = crate::model::topological_order(&g).ok_or("the model contains a loop")?;
                    let mut outputs = std::collections::HashMap::<String, OutputRef>::new();
                    for i in order {
                        let node = g.nodes.get(i).ok_or("missing model node")?;
                        use crate::project::ModelNodeKind;
                        match node.kind {
                            ModelNodeKind::Input => {
                                let name = node.layer.as_deref().ok_or("model input has no layer")?;
                                let from = if let Some(l) = self.context().map().layer_by_name(name) {
                                    OutputRef::ExistingLayer(LayerKey::of(self.context().map(), l))
                                } else if let Some(t) =
                                    crate::project::find_table(&self.s.project.tables, name).and_then(|i| self.s.project.tables.get(i))
                                {
                                    OutputRef::ExistingTable(t.id)
                                } else {
                                    return Err(format!("no model input layer or table '{name}'").into());
                                };
                                outputs.insert(node.id.clone(), from);
                            }
                            ModelNodeKind::Output => {
                                let edge = g
                                    .edges
                                    .iter()
                                    .find(|e| e.to == node.id && e.to_port == crate::model::IN)
                                    .ok_or("model output has no input")?;
                                let from = outputs.get(&edge.from).cloned().ok_or("model output's source is unresolved")?;
                                outputs.insert(node.id.clone(), from);
                            }
                            ModelNodeKind::Tool => {
                                let tool = node.tool.as_deref().ok_or("model tool missing")?;
                                let pin = ToolPin::resolve(tool)?;
                                let mut p = match &node.params {
                                    Value::Object(o) => Value::Object(o.clone()),
                                    _ => json!({}),
                                };
                                let mut wires = Vec::new();
                                for param in pin.spec().params.iter().filter(|p| layer_kind(p.kind)) {
                                    let edges = g.edges.iter().filter(|e| e.to == node.id && e.to_port == param.name).collect::<Vec<_>>();
                                    if edges.is_empty() {
                                        continue;
                                    }
                                    let from = edges
                                        .iter()
                                        .map(|e| {
                                            outputs.get(&e.from).cloned().ok_or_else(|| "the model's wired input is unresolved".to_string())
                                        })
                                        .collect::<Result<Vec<_>, _>>()?;
                                    p[param.name] = json!("[output of an earlier model node]");
                                    wires.push(Wire { key: param.name.into(), from });
                                }
                                let mut child = self.tool_wired(tool, &p, wires)?;
                                child.graph_output = true;
                                outputs.insert(node.id.clone(), OutputRef::Node(child.number));
                                n.children.push(child);
                            }
                        }
                    }
                }
            }
        }
        self.stack.pop();
        Ok(())
    }
}
impl Node {
    /// Checks every known child before a script's first irreversible operation, using one engine table.
    pub(super) fn decision(&self, s: &Session, scope: &Scope) -> Result<Decision, String> {
        self.decision_with(s, scope, &DecisionContext::default())
    }

    pub(super) fn decision_with(&self, s: &Session, scope: &Scope, context: &DecisionContext) -> Result<Decision, String> {
        /// Visits ordered children under their content-bound item restriction.
        fn visit(s: &Session, scope: &Scope, n: &Node, context: &DecisionContext) -> Result<Decision, String> {
            let own = decide::decide(s, scope, n, context);
            let mut d = Decision::Allow;
            let scope = n.children_scope(scope);
            // Report the actual pinned child operation before its vehicle's broad effects.
            // Both decisions still finish before the vehicle's first effect.
            for c in &n.children {
                let child = visit(s, &scope, c, context).map_err(|e| {
                    c.line.map_or_else(
                        || e.clone(),
                        |line| rustgis_data::error::ErrorCode::with_context(&e, format!("line {line} ({})", c.id())),
                    )
                })?;
                d = d.max(child);
            }
            Ok(d.max(own?))
        }
        visit(s, scope, self, context)
    }
    /// The scope this node's children are decided in: an untrusted item's content-bound restriction.
    fn children_scope(&self, scope: &Scope) -> Scope {
        let mut scope = scope.clone();
        if let Some((kind, name, false, _)) = &self.item {
            scope.kind = super::scope::Kind::Item { kind, name: name.clone(), within: Box::new(scope.kind) };
        }
        scope
    }
    /// Fixes, as the plan is reviewed, the guard each step opens its files under, so a file
    /// swapped for a link into RustGIS's own folders between the approval and the run is refused
    /// as it is opened; the step's admission keeps it ([`Session::admit`], #4005).
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn guard_opens(&mut self, context: &DecisionContext, scope: &Scope) {
        self.open_guard = OpenGuard(decide::open_guard(context, scope, self, None));
        let scope = self.children_scope(scope);
        for c in &mut self.children {
            c.guard_opens(context, &scope);
        }
    }
}
impl Plan {
    /// Exact approval uses the same decision as unbounded allowed-path preflight.
    pub(super) fn decision(&self, s: &Session, scope: &Scope) -> Result<Decision, String> {
        self.root.decision(s, scope)
    }
    /// Produces a bounded sanitized display copy; raw equality data remains private. At the
    /// assistant's full access (`full_access`) the reason is one of the few that still ask there.
    pub(super) fn review(&self, remember: bool, full_access: bool) -> Result<Review, String> {
        /// Refuses parameters too large to present before constructing an approval card.
        fn raw_size(n: &Node) -> usize {
            n.params.to_string().len().saturating_add(n.children.iter().map(raw_size).sum::<usize>())
        }
        if raw_size(&self.root) > MAX_REVIEW {
            return Err("too long to show in full; run it yourself or ask for a smaller request".into());
        }
        /// Lists every asking node and counts project-only edits without exposing private bindings.
        fn shown(
            n: &Node,
            steps: &mut Vec<String>,
            edits: &mut usize,
            details: &mut Vec<ReviewDetail>,
            secrets_hidden: &mut bool,
        ) -> Result<(), String> {
            if !n.display.targets.is_empty() || !n.display.places.is_empty() {
                details.push(n.display.clone());
            }
            if n.effects.iter().any(|e| !matches!(e, Effect::Edits | Effect::History)) {
                let (reviewed, hidden) = shown_params(n)?;
                *secrets_hidden |= hidden;
                let mut line = format!("{} {}", n.id(), reviewed);
                if let Op::Plugin(_, p) = &n.op {
                    line.push_str(&format!(
                        " — {} {:?}, SHA-256 {}, permissions {:?}",
                        crate::project_log::review_params(&json!(p.0.manifest.name))?,
                        p.0.manifest.runtime,
                        p.0.sha256,
                        p.0.manifest.permissions
                    ));
                }
                if let Op::Tool(t) = &n.op
                    && let Some(p) = &t.plugin
                {
                    line.push_str(&format!(
                        " — {} {:?}, SHA-256 {}, permissions {:?}",
                        crate::project_log::review_params(&json!(p.0.manifest.name))?,
                        p.0.manifest.runtime,
                        p.0.sha256,
                        p.0.manifest.permissions
                    ));
                }
                steps.push(line);
            } else {
                *edits += 1;
            }
            for c in &n.children {
                shown(c, steps, edits, details, secrets_hidden)?;
            }
            Ok(())
        }
        let mut steps = Vec::new();
        let mut edits = 0;
        let mut details = Vec::new();
        let mut secrets_hidden = false;
        shown(&self.root, &mut steps, &mut edits, &mut details, &mut secrets_hidden)?;
        let defaults = self.picked.as_ref().map(|(active, selection)| {
            let name = |id: &u32| {
                rustgis_data::diagnostics::Redacted::new(
                    self.names.iter().find(|(_, n)| n == id).map(|(name, _)| name.as_str()).unwrap_or("(missing layer)"),
                )
                .into_string()
            };
            (active.as_ref().map(name), selection.iter().map(name).collect())
        });
        let (shown_root, root_hidden) = shown_params(&self.root)?;
        secrets_hidden |= root_hidden;
        let what = format!("{} {}", self.root.id(), shown_root);
        /// Finds the strongest reason across all frozen steps, including nested tools.
        fn all_effects(n: &Node) -> Effects {
            n.children.iter().fold(n.effects, |e, c| e.union(all_effects(c)))
        }
        let all = all_effects(&self.root);
        /// What each step that saves words as the user's saves, in order: every one is shown, as
        /// a task's steps are nowhere else on the card.
        fn users_words(n: &Node, out: &mut Vec<Explanation>, secrets_hidden: &mut bool) {
            if decide::users_word(n.id()) {
                *secrets_hidden |= n.masks_reason();
                out.push(n.explanation(n.effects));
            }
            for c in &n.children {
                users_words(c, out, secrets_hidden);
            }
        }
        let mut words = Vec::new();
        users_words(&self.root, &mut words, &mut secrets_hidden);
        let only_edits = all.iter().all(|e| matches!(e, Effect::Edits | Effect::History));
        // At full access, an effect alone may not explain why approval is needed.
        let explanation = match full_access {
            _ if only_edits && !words.is_empty() => words.remove(0),
            true if all.contains(Effect::Replaces) => (decide::reason(Effects::NONE.with(Effect::Replaces)), vec![]),
            true => ("this operation needs approval at Full access", vec![]),
            false => self.root.explanation(all),
        };
        let filled = |(template, fields): &Explanation| {
            fields.iter().fold(template.to_string(), |text, (key, value)| text.replace(&format!("{{{key}}}"), value))
        };
        let mut why = filled(&explanation);
        // Both reason-only callers and translated cards use the same frozen script locations.
        let lines = self
            .root
            .children
            .iter()
            .filter_map(|n| {
                n.line
                    .filter(|_| n.effects.iter().any(|e| !matches!(e, Effect::Edits | Effect::History)))
                    .map(|line| (line, n.id().to_string()))
            })
            .collect::<Vec<_>>();
        if !lines.is_empty() {
            let locations = lines.iter().map(|(line, id)| format!("line {line} ({id})")).collect::<Vec<_>>();
            why = format!("{}: {why}", locations.join("; "));
        }
        for word in &words {
            why = format!("{why}; {}", filled(word));
        }
        if bounded_size(&(&what, &why, &steps, &details, &defaults, &explanation, &words, &lines), MAX_REVIEW).is_err() {
            return Err("too long to show in full; run it yourself or ask for a smaller request".into());
        }
        Ok(Review { what, why, steps, remember, edits, defaults, explanation, words, details, lines, secrets_hidden })
    }
}

/// Identifies schema roles that can carry model output wires.
fn layer_kind(kind: rustgis_analysis::ParamKind) -> bool {
    use rustgis_analysis::ParamKind::*;
    matches!(kind, Layer | PolygonLayer | PointLayer | LineLayer | VectorLayer | RasterLayer | VectorLayers | RasterLayers)
}
/// Rejects nested/external interpolation that cannot be resolved to a dataset wire.
fn dynamic(v: &Value, depth: usize) -> bool {
    if depth > 8 {
        return true;
    }
    match v {
        Value::String(t) => t.strip_prefix('%').is_some_and(|n| n.parse::<usize>().is_ok()),
        Value::Array(a) => a.iter().any(|v| dynamic(v, depth + 1)),
        Value::Object(o) => o.values().any(|v| dynamic(v, depth + 1)),
        _ => false,
    }
}

/// Captures live source identity, including streamed and raster locations, without redaction.
pub(super) fn private_source(l: &rustgis_map::Layer) -> Value {
    json!({"data":l.dataset.source,"streamed":l.source.as_ref().map(|s|(&s.path,&s.table,&s.gdal,&s.duckdb,&s.postgis,&s.mysql,&s.sqlserver)),"raster":l.raster.as_ref().and_then(|r|r.path.as_ref()),
        "zarr":l.raster.as_ref().and_then(|r|r.time_zarr.as_ref()).map(|z|(&z.store,&z.variable,&z.index,&z.dim,z.offset,&z.crs)),
        "postgis":l.postgis.as_ref().map(|p|(&p.origin,&p.key,p.srid,p.writable,&p.condition,p.limit)),
        "gpkg":l.gpkg.as_ref().map(|p|(&p.path,&p.table,&p.key,&p.geometry,p.srs_id,&p.geometry_type,p.z,p.m,&p.revision,p.writable,p.limit))})
}
impl Session {
    /// Captures only already available connection state; never reads the secret store.
    pub(super) fn policy_accounts(&self) -> Value {
        json!({"connections":
            self.connections
                .connections
                .iter()
                .map(|c| json!({"definition":c,"password":self.database_logins.known_password(&c.id).map(|p|p.expose())}))
                .collect::<Vec<_>>(),
            "web":{"selected":self.database_logins.web_selections(),"active":self.web_logins.active_ids()}
        })
    }
    /// What a continuation compares of the accounts. A token generation belongs to a login
    /// identity, not to its display name or service path, and it holds identity only: no
    /// connection's session secret (a live token included) stays in it, since `poll` checks the
    /// target's login identity itself. Everything else, including which logins are active, keeps
    /// the full check, so logging in or out of another connection while one is pending ends it.
    pub(super) fn continuation_accounts(&self, node: &Node) -> Value {
        let mut accounts = self.policy_accounts();
        if node.id() != "connection.generateToken" {
            return accounts;
        }
        let id = node.params.get("id").and_then(Value::as_str);
        if let Some(rows) = accounts.get_mut("connections").and_then(Value::as_array_mut) {
            for row in rows {
                let Some(row) = row.as_object_mut() else { continue };
                row.insert("password".into(), Value::Null);
                let target = row.get("definition").and_then(|d| d.get("id")).and_then(Value::as_str) == id;
                let keeps_origin = id
                    .and_then(|id| self.connections.find(id))
                    .filter(|c| c.auth == "arcgis" && crate::connections::SERVICE_KINDS.contains(&c.kind.as_str()));
                if let (true, Some(c), Some(definition)) = (target, keeps_origin, row.get_mut("definition").and_then(Value::as_object_mut))
                {
                    definition.insert("name".into(), Value::Null);
                    definition.insert("address".into(), json!(crate::connections::login_origin(c)));
                }
            }
        }
        accounts
    }
}

/// What a batch's tool reaches beyond a built-in's, without its per-item parameters.
pub(super) fn batch_tool_effects(name: &str) -> Result<Effects, String> {
    let pin = ToolPin::resolve(name)?;
    let mut e = Effects::NONE;
    if pin.plugin.is_some() {
        e = e.with(Effect::Plugin);
    }
    if pin.resolved.source().is_some_and(|s| s != "geolibre" && s != rustgis_plugins::tools::SOURCE) {
        e = e.with(Effect::Unreviewed);
    }
    Ok(e)
}

/// Projects pinned tool effects for compatibility consumers; execution still uses its own token.
pub(super) fn tool_effect_node(name: &str, params: &Value) -> Result<Effects, String> {
    let pin = ToolPin::resolve(name)?;
    let _ = pin.resolved.resolve_params(params)?;
    let mut e = Effects::NONE.with(Effect::Edits);
    if pin.plugin.is_some() {
        e = e.with(Effect::Plugin);
    }
    if pin.resolved.source() == Some("geolibre") || crate::cmd::gp::reads_files(pin.spec()) || crate::cmd::gp::writes_files(pin.spec()) {
        e = e.with(Effect::Files);
    }
    if pin.resolved.source().is_some_and(|s| s != "geolibre" && s != rustgis_plugins::tools::SOURCE) {
        e = e.with(Effect::Unreviewed);
    }
    Ok(e)
}

/// A node's parameters as a review shows them, and whether anything was taken out of them for
/// showing (a key, a password, a credential in an address or a query). A query is shown with what
/// the SQL secret remover takes out too (a `SET … TO` key). Laying JSON in the text out again
/// isn't taking anything out.
fn shown_params(n: &Node) -> Result<(Value, bool), String> {
    let mut params = n.params.clone();
    if matches!(n.id(), "sql.query" | "layer.addSql")
        && let Some(raw) = n.params.get("sql").and_then(Value::as_str)
    {
        params["sql"] = Value::String(crate::roles::sql_secrets_removed(raw));
    }
    // A script's queries likewise, line by line: the script's text is what the card heads with.
    if let Some(script) = n.params.get("script").and_then(Value::as_str)
        && let Ok(lines) = crate::cmd::workflows::script_commands(script)
    {
        // Each line keeps its own ending, and only a line with something taken out is written
        // again: the rest stay as they were.
        let mut text: Vec<String> = script.split_inclusive('\n').map(str::to_string).collect();
        for (line, id, mut line_params) in lines {
            let Some(raw) = line_params.get("sql").and_then(Value::as_str).filter(|_| matches!(id.as_str(), "sql.query" | "layer.addSql"))
            else {
                continue;
            };
            let clean = crate::roles::sql_secrets_removed(raw);
            if clean != raw
                && let Some(slot) = text.get_mut(line.saturating_sub(1))
            {
                let ending = &slot[slot.trim_end_matches(['\r', '\n']).len()..];
                let ending = ending.to_string();
                line_params["sql"] = Value::String(clean);
                *slot = format!("{id} {line_params}{ending}");
            }
        }
        params["script"] = Value::String(text.concat());
    }
    let reviewed = crate::project_log::review_params(&params)?;
    let hidden = reviewed != laid_out_value(&n.params);
    Ok((reviewed, hidden))
}

/// [`laid_out`] for each text in `v`.
fn laid_out_value(v: &Value) -> Value {
    match v {
        Value::String(t) => Value::String(laid_out(t)),
        Value::Array(a) => Value::Array(a.iter().map(laid_out_value).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), laid_out_value(v))).collect()),
        other => other.clone(),
    }
}

/// `text` with the JSON in it laid out as a review shows it, nothing taken out: what a review's
/// text is compared with to tell secrets removed from layout.
fn laid_out(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(['{', '[']) {
        let (before, from) = rest.split_at(at);
        out.push_str(before);
        let mut values = serde_json::Deserializer::from_str(from).into_iter::<Value>();
        match values.next() {
            Some(Ok(value @ (Value::Object(_) | Value::Array(_)))) => {
                out.push_str(&value.to_string());
                rest = from.get(values.byte_offset()..).unwrap_or("");
            }
            _ => {
                let Some(first) = from.chars().next() else { break };
                out.push(first);
                rest = from.get(first.len_utf8()..).unwrap_or("");
            }
        }
    }
    out.push_str(rest);
    out
}

impl Node {
    /// Refuses each exclusion this or a step of it asks for that the command would refuse, and one
    /// that leaves its layer to whichever is active, which the card couldn't name.
    pub(super) fn exclusions_asked(&self) -> Result<(), String> {
        if decide::users_word(self.id()) {
            // The command reads any other value (a list, say) as the active layer.
            if !matches!(self.params.get("layer"), Some(Value::String(_) | Value::Number(_))) {
                return Err(rustgis_data::error::ErrorCode::MissingParameter
                    .message("layer is required: give one layer's name or id, which the user is shown when asked"));
            }
            crate::attention::exclusions::asked(&self.params)?;
        }
        self.children.iter().try_for_each(Self::exclusions_asked)
    }
    /// Whether this or a step of it saves words as the user's that a card can't show whole.
    pub(super) fn masks_reason(&self) -> bool {
        let reason = self.params.get("reason").and_then(Value::as_str).filter(|_| decide::users_word(self.id()));
        reason.is_some_and(|r| rustgis_data::diagnostics::Redacted::new(r).into_string() != r)
            || self.children.iter().any(Self::masks_reason)
    }
    /// Preserves the established operation-specific explanation; values are display-only.
    fn explanation(&self, effects: Effects) -> Explanation {
        let clean = |v: &str| rustgis_data::diagnostics::Redacted::new(v).into_string();
        match self.id() {
            "layer.addSql" | "sql.query" => match self.params.get("database").and_then(Value::as_str).filter(|d| !d.trim().is_empty()) {
                Some(d) => (
                    "it runs an SQL query, which can read files on this computer and addresses on the internet (as can views in the database {database})",
                    vec![("database", clean(d))],
                ),
                None => ("it runs an SQL query, which can read files on this computer and addresses on the internet", vec![]),
            },
            "snapshot" if super::snapshot_save_path(&self.params).is_some() => ("it writes a file on this computer", vec![]),
            "snapshot" if effects.contains(Effect::Files) && !effects.contains(Effect::Network) => {
                ("it reads files on this computer", vec![])
            }
            "project.importGeolibre" => ("it adds the files and web addresses a GeoLibre project names", vec![]),
            "project.importArcgisPro" => ("it reads files named by an ArcGIS Pro document", vec![]),
            "project.importQgis" => ("it adds the files and web addresses a QGIS project names", vec![]),
            "layer.addDownload" => ("it completes a download that may import a project and its referenced sources", vec![]),
            // What it excludes and the reason it saves as the user's; the layer is in the card's
            // target details.
            "attention.exclude" => {
                match (self.params.get("scope").and_then(Value::as_str), self.params.get("reason").and_then(Value::as_str).map(str::trim)) {
                    (Some("layer"), Some(reason)) => (
                        "it takes the whole layer out of Needs attention and saves this as your reason: {reason}",
                        vec![("reason", clean(reason))],
                    ),
                    (_, Some(reason)) => {
                        // Each fingerprint is a shape: features with the same shape share one. Read as
                        // the command reads them, so one written two ways counts once.
                        let shapes = crate::attention::exclusions::asked(&self.params).ok().and_then(|a| a.3).map_or(0, |f| f.len());
                        if shapes == 1 {
                            return (
                                "it takes the features with 1 shape out of Needs attention and saves this as your reason: {reason}",
                                vec![("reason", clean(reason))],
                            );
                        }
                        (
                            "it takes the features with {count} shapes out of Needs attention and saves this as your reason: {reason}",
                            vec![("count", shapes.to_string()), ("reason", clean(reason))],
                        )
                    }
                    _ => ("it saves a reason as yours", vec![]),
                }
            }
            _ => match &self.op {
                Op::Plugin(..) => ("it runs a plugin's command", vec![]),
                Op::Tool(pin) if pin.plugin.is_some() => ("it runs a plugin's tool ({tool})", vec![("tool", clean(pin.spec().id))]),
                _ => {
                    // What saves words as the user's is shown apart, each one.
                    for child in self.children.iter().filter(|c| !decide::users_word(c.id())) {
                        let reason = child.explanation(child.effects);
                        if reason.0 != decide::reason(child.effects) {
                            return reason;
                        }
                    }
                    (decide::reason(effects), vec![])
                }
            },
        }
    }
}
