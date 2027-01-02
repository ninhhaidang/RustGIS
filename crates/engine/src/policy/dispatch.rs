use super::plan::OutputRef;
use super::{
    AssistantAccess, Call, Node, Outcome, Pending, Permit, PluginPin, Remembered, Scope, ToolPin,
    decide::{Decision, DecisionContext},
    plan::{CallKind, LayerKey, Op, Plan, Target},
    scope::{Continuation, Kind, Narrow},
};
use crate::{CmdResult, CommandSpec, RunResult, Session};
use serde_json::{Value, json};
use std::sync::Arc;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) const JOURNAL_EXTERNAL: &str = "it reads or writes outside the project";

#[cfg(not(target_arch = "wasm32"))]
fn journal_external(node: &Node, reads_local: bool) -> bool {
    let effects = if reads_local { node.effects.without_files() } else { node.effects };
    effects.reaches_outside_project() || node.children.iter().any(|child| journal_external(child, false))
}

pub(crate) enum Txn {
    Own,
    Shared,
}
/// The only key accepted by raw runners; construction is private to this module.
pub(crate) struct Authorized<T> {
    op: T,
    node: Arc<Node>,
}
impl<T> Authorized<T> {
    /// Borrows the immutable admitted operation; possession never permits replacing its node.
    pub(crate) fn op(&self) -> &T {
        &self.op
    }
}
pub(crate) enum CommandOp {
    Registered { spec: CommandSpec, params: Value },
    Plugin { cmd: rustgis_plugins::PluginCommand, pin: PluginPin, params: Value },
}
/// A single plugin invocation held before handler dispatch. Its operation and authority are
/// engine-owned; it cannot be cloned, serialized or captured from a handler that may roll back.
pub struct PreparedCommand {
    op: Authorized<CommandOp>,
    completion: super::Deferred,
}
impl PreparedCommand {
    /// Checks the held invocation without consuming it or granting a replacement load authority.
    pub fn is_current(&self) -> bool {
        self.completion.0.check().is_ok()
    }
}
pub(crate) struct ToolOp {
    pub(crate) pin: ToolPin,
    pub(crate) params: Value,
    /// The credits of the layers it reads, taken as it starts.
    credits: Vec<String>,
}
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct RasterOp {
    pub(crate) spec: CommandSpec,
    pub(crate) params: Value,
}
pub(crate) struct ModelOp {
    pub(crate) name: String,
    pub(crate) graph: crate::project::ModelGraph,
}
#[derive(Default)]
pub(crate) struct State {
    scopes: Vec<Scope>,
    nodes: Vec<Arc<Node>>,
    cursor: Option<Cursor>,
    epoch: Arc<std::sync::atomic::AtomicU64>,
    pub(super) work: super::downloads::Work,
    /// The folder Project folder access works in instead of the saved project's
    /// ([`crate::Session::grant_assistant_folder`]).
    pub(super) folder: Option<super::GrantedFolder>,
}
struct Cursor {
    plan: Arc<Plan>,
    frames: Vec<(Vec<Node>, usize)>,
    designated: Vec<LayerKey>,
    outputs: std::collections::BTreeMap<u16, OutputRef>,
    made_layers: Vec<LayerKey>,
    made_tables: Vec<u32>,
}
/// Workflows the planner can expand before any of their steps run.
fn preflights_automation(scope: &Scope, node: &Node) -> bool {
    matches!(scope.access_level(), Some(AssistantAccess::Full | AssistantAccess::ProjectFolder))
        && matches!(node.id(), "script" | "script.run" | "task.run" | "notebook.run" | "model.run")
}

impl Session {
    /// Holds a plugin command at the pre-handler UI queue boundary, inheriting the current scope.
    /// A handler or approved composite must run its children synchronously through normal dispatch.
    pub fn prepare_command(&mut self, id: &str, params: &Value) -> Result<PreparedCommand, String> {
        if self.depth > 0 || !self.policy.nodes.is_empty() || self.policy.cursor.is_some() {
            return Err("plugin commands can only be queued before handler dispatch".into());
        }
        if !id.starts_with(rustgis_plugins::PREFIX) {
            return Err("only plugin commands can wait in the UI command queue".into());
        }
        let op = self.authorize(id, params)?;
        let completion = super::Deferred(self.continuation_for(op.node.clone())?);
        Ok(PreparedCommand { op, completion })
    }
    /// Consumes the held invocation under its initiating owner, with ordinary command bookkeeping.
    pub fn run_prepared(&mut self, prepared: PreparedCommand) -> CmdResult {
        let PreparedCommand { op, completion } = prepared;
        let (id, params) = match op.op() {
            CommandOp::Plugin { cmd, params, .. } => (cmd.id.clone(), params.clone()),
            _ => return Err("not a prepared plugin command".into()),
        };
        self.with_deferred_downloads(|s| {
            s.command_epilogue(&id, &params, |s| {
                s.check_delivery(&completion.0)?;
                // Native clicks retain dynamic plugin host calls, including a second queued click
                // that names the first one's output. Restricted callers keep their exact targets.
                if !completion.0.native_tool_owner() && *op.node != s.command_node(&id, &params)? {
                    return Err("the queued command changed since it was authorized".into());
                }
                s.resume(&completion.0, |s| s.invoke(op, Txn::Own))?
            })
        })
    }
    /// [`Session::run_prepared`], its error kept with what is known of it as
    /// [`Session::run_detailed`] keeps it: for a plugin's command queued by the window.
    pub fn run_prepared_detailed(&mut self, prepared: PreparedCommand) -> RunResult {
        let (id, params) = match prepared.op.op() {
            CommandOp::Plugin { cmd, params, .. } => (cmd.id.clone(), params.clone()),
            _ => return Err("not a prepared plugin command".into()),
        };
        self.run_attempt(&id, &params, |s| s.run_prepared(prepared))
    }
    /// Admits a file read before its picker, freezes a layer selector, and seals its owner.
    pub(crate) fn start_read(&mut self, command: &str, params: &Value) -> Result<crate::cmd::reads::ReadAhead, String> {
        if self.depth > 0 || !self.policy.nodes.is_empty() || self.policy.cursor.is_some() {
            return Err("background reads can only start before handler dispatch".into());
        }
        self.capture_read(command, params)
    }
    /// Whether the caller selects the command's background read with these parameters.
    /// MCP may supply its parameters as JSON object text.
    pub fn starts_in_background(&self, id: &str, params: &Value, caller: crate::BackgroundCaller) -> bool {
        self.starts_in_background_on(id, params, caller, cfg!(not(target_arch = "wasm32")))
    }

    pub(crate) fn starts_in_background_on(&self, id: &str, params: &Value, caller: crate::BackgroundCaller, native: bool) -> bool {
        use crate::{BackgroundCaller, ScopedRead, cmd};

        let Some(command) = cmd::spec(id).filter(|command| command.declares_scoped_read()) else { return false };
        let decoded;
        let params = match (caller, params) {
            (BackgroundCaller::Mcp, Value::Null | Value::String(_)) => {
                let Ok(value) = crate::params_envelope(Some(params)) else { return false };
                decoded = value;
                &decoded
            }
            (BackgroundCaller::Assistant, _) | (BackgroundCaller::Mcp, Value::Object(_)) => params,
            (BackgroundCaller::Mcp, _) => return false,
        };
        let assistant = caller == BackgroundCaller::Assistant;
        match command.scoped_read {
            ScopedRead::None => false,
            ScopedRead::Native => !assistant || native,
            ScopedRead::Identify => {
                !assistant
                    || (params.get("defer").and_then(cmd::bool_value) != Some(true)
                        && self.map().layers.iter().any(|l| l.raster.as_ref().is_some_and(|r| r.reads_in_place())))
            }
            ScopedRead::Spectral => cmd::imagery::spectral_reads_in_place(self, params),
            ScopedRead::Surface => cmd::surface::reads_in_place(self, id, params),
            ScopedRead::RasterUnits => (!assistant || native) && cmd::raster::reads_units(self, params),
            ScopedRead::AmbiguousAreas => native && cmd::design::measures_ambiguous_areas(self, id, params),
            ScopedRead::Ratios => native && cmd::layer::reads_ratios(self, params),
            ScopedRead::Package => native && cmd::layer::lists_package_ahead(params),
            ScopedRead::Export => native && cmd::exports::writes_off_the_window(self, id, params),
            ScopedRead::SearchArea => native && cmd::stac_area::makes_ahead(id, params),
        }
    }

    /// Admits a scoped read before dispatch, retaining its original scope and one-use approval
    /// through the worker and landing. Composite/handler capture
    /// remains forbidden, including when an approval cursor is already active.
    pub fn start_scoped_archive_read(
        &mut self,
        scope: Scope,
        call: &Call,
        permit: Option<Permit>,
    ) -> Result<crate::cmd::reads::ReadAhead, String> {
        if self.depth > 0 || !self.policy.nodes.is_empty() || self.policy.cursor.is_some() || !self.policy.scopes.is_empty() {
            return Err("background reads can only start before handler dispatch".into());
        }
        const SCOPED_READ_REQUIRED: &str = "only a command that declares a scoped read can prepare one";
        let CallKind::Command { id, params } = &call.kind else {
            return Err(SCOPED_READ_REQUIRED.into());
        };
        if !crate::cmd::spec(id).is_some_and(CommandSpec::declares_scoped_read) {
            return Err(SCOPED_READ_REQUIRED.into());
        }
        let capture = |s: &mut Session| s.capture_scoped(id, params);
        match permit {
            Some(p) => {
                if p.request != call.request {
                    return Err("this approval belongs to another request".into());
                }
                self.run_plan_with(scope, p.plan, call, capture)
            }
            None => self.with_scope(scope, capture)?,
        }
    }
    /// What a scoped command prepares: its export's writing, or its read.
    fn capture_scoped(&mut self, command: &str, params: &Value) -> Result<crate::cmd::reads::ReadAhead, String> {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some((command, label)) = crate::cmd::exports::runs_in_background(command) {
            return std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.check_export_command(command, params)?;
                let (op, run) = self.capture_export(command, params)?;
                Ok(crate::cmd::reads::ReadAhead::exporting(op, run))
            }))
            .unwrap_or_else(|payload| Err(crate::bug(label, payload.as_ref())));
        }
        self.capture_read(command, params)
    }
    /// What [`Session::run`] asks of a command before it authorizes it, for an export that is
    /// prepared instead of run: its extension is on, its keys are ones it reads, and its
    /// conditions hold for the layer it names.
    #[cfg(not(target_arch = "wasm32"))]
    fn check_export_command(&mut self, command: &str, params: &Value) -> Result<(), String> {
        let Some(&spec) = self.registry.get(command) else { return Err(self.unknown_command(command)) };
        if let Some(why) = self.extensions.blocks(command) {
            return Err(why);
        }
        self.unread_keys(&spec, params, true)?;
        match self.conditions(&spec, params).0 {
            Some(why) => Err(self.condition_error(&spec, params, why)),
            None => Ok(()),
        }
    }
    /// Private pre-handler capture shared by native reads and the exact scoped archive entry.
    /// Preparation runs outside command dispatch and needs its own last-resort panic guard.
    fn capture_read(&mut self, command: &str, params: &Value) -> Result<crate::cmd::reads::ReadAhead, String> {
        // Before the worker takes its copy of the rows, and before it works for nothing (#4161).
        self.refresh_joins();
        crate::cmd::join::refuse_write(self, command, params)?;
        let label = self.registry.get(command).map(|spec| spec.label).unwrap_or(command);
        let prepared = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.capture_read_inner(command, params)))
            .unwrap_or_else(|payload| Err(crate::bug(label, payload.as_ref())));
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.import_opened = None;
        }
        prepared
    }

    fn capture_read_inner(&mut self, command: &str, params: &Value) -> Result<crate::cmd::reads::ReadAhead, String> {
        // Before the policy plan or the journal makes a copy of inline document text.
        if command == crate::cmd::arcgis_pro::ID {
            crate::cmd::arcgis_pro::check_size(params)?;
        }
        if crate::cmd::reads::in_background(command).is_none() {
            return Err(crate::cmd::reads::not_in_background(command));
        }
        let original_params = params;
        // Zooms without params (the ribbon's Full Extent and Zoom To Layer), label commands, Paste
        // Symbology, Suggest Visibility Ranges, tasks, notebooks, Feature Cache's fills, Prepare
        // Plugin Environment and summaries and trends over time, a STAC search or collection list and
        // Check Map Colors with null params read as `{}`; other reads still need an object.
        let null_as_empty = crate::cmd::shown::COMMANDS.contains(&command)
            || matches!(
                command,
                "labels.convert"
                    | "labels.report"
                    | "layer.pasteSymbology"
                    | "map.suggestScaleRanges"
                    | "task.run"
                    | "notebook.run"
                    | "cache.fill"
                    | "cache.auto"
                    | "plugin.prepare"
                    | "zarr.reduce"
                    | "cube.reduce"
                    | "cube.trend"
                    | "stac.search"
                    | "stac.collections"
                    | "map.checkColors"
            );
        let mut params = if null_as_empty && params.is_null() {
            Default::default()
        } else {
            params.as_object().cloned().ok_or("read parameters must be an object")?
        };
        // Scoped image reads, previews, and geometry calculations retain the raw invocation that
        // was approved. Their admitted owner pins the resolved target; landing rechecks that these
        // selectors still name it (for `edit.calculateGeometry`, `geometry_calc::land_computed`
        // re-resolves `s.layer_id(p)` and requires `id == c.plan.id && layer.instance_id() == c.instance`).
        let keeps_approved_selector = (matches!(
            command,
            "edit.previewShapeConversion" | "raster.imageGrid" | "raster.spectral" | "raster.scaled" | "edit.calculateGeometry"
        ) || crate::cmd::surface::COMMANDS.contains(&command))
            && !self.policy_user();
        let pins_layer = matches!(
            command,
            "layer.loadAll"
                | "layer.reloadData"
                | "layer.repairSource"
                | "labels.convert"
                | "source.syncState"
                | "table.statistics"
                | "info.chart"
                | "data.similar"
                | "data.profile"
                | "data.explore"
                | "raster.imageGrid"
                | "raster.spectral"
                | "raster.scaled"
                | "edit.previewShapeConversion"
                | "layer.sizeBy"
                | "layer.symbology"
                | "layer.styleRoads"
                | "map.checkColors"
                | "analysis.route"
                | "analysis.simulate"
                | "style.apply"
                | "style.importQgis"
                | "edit.calculateGeometry"
        ) && !keeps_approved_selector;
        let pins_surface_target = crate::cmd::surface::reads_in_place(self, command, original_params)
            && !(command == "edit.addPoint" && crate::cmd::edit::point_target(self, original_params)?.is_none())
            && !keeps_approved_selector;
        let converts_layer_field = command == "edit.convertField" && params.get("table").is_none_or(Value::is_null);
        if pins_layer || pins_surface_target || converts_layer_field {
            let id = self.layer_id(&Value::Object(params.clone()))?;
            params.insert("layer".into(), json!(id));
        }
        // Zoom To Layer and Paste Symbology land on the layers selected as they were asked, not
        // those selected by then, and Zoom Frame on the layout and frame open then.
        if matches!(command, "layer.zoomTo" | "layer.pasteSymbology") && !keeps_approved_selector {
            let ids = crate::cmd::layer::layer_ids(&*self, &Value::Object(params.clone()))?;
            params.insert("layer".into(), json!(ids));
        }
        if command == "layout.frameZoom" && !keeps_approved_selector {
            // The layout itself is kept by its identity with what is measured (`cmd::shown`).
            let (_, frame) = crate::cmd::layout::frame_zoom_target(self, &Value::Object(params.clone()))?;
            params.insert("element".into(), json!(frame));
            // And the layer it zooms to by its id, as the other zooms are: a name is looked up
            // again when it lands, after layers may have been renamed.
            let given = Value::Object(params.clone());
            if crate::cmd::ps(&given, "to") == Some("layer")
                && let Some((_, ids)) = crate::cmd::layout::frame_zoom_layers(self, &given)
                && let Some(id) = ids.first()
            {
                params.insert("layer".into(), json!(id));
            }
        }
        // A task run without an explicit task name lands on the task selected when the read
        // started, never silently switching to a different last task if it is removed (#4846).
        if command == "task.run" && crate::cmd::ps(&Value::Object(params.clone()), "task").is_none() && self.policy_user() {
            let name = crate::cmd::items::task_ref(self, &Value::Object(params.clone()))?.name.clone();
            params.insert("task".into(), json!(name));
        }
        // A notebook is pinned by name, so switching or removing one while the run waits doesn't
        // retarget it (#5670).
        if command == "notebook.run" && self.policy_user() {
            let name = self.item_name("notebook", &Value::Object(params.clone()))?;
            params.insert("notebook".into(), json!(name));
        }
        // A QGIS project's import runs on a copy that borrows the logins its services need: they
        // are opened here, before its approval and its read record the accounts they are checked
        // against (#2476).
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.import_opened = None;
            if command == "project.importQgis" && self.policy_user() {
                // On the file the import will read, beside a saved project (#4045): the read is
                // authorized on these paths, so the opened import matches it.
                let given = Value::Object(params.clone());
                let read = self.command_paths(command, &given);
                self.import_opened = crate::cmd::qgis::open_import_logins(self, &read);
            }
        }
        // The opened import is let go on every way out, refused or prepared: logins it opened end
        // again unless the import holding them lands (`service_logins::reclaim_held`).
        (|s: &mut Self| -> Result<crate::cmd::reads::ReadAhead, String> {
            let mut op = s.authorize(command, &Value::Object(params))?;
            s.check_read_command(&op)?;
            if let CommandOp::Registered { spec, params } = &op.op {
                s.open_first(spec, params, &mut op.node)?;
            }
            let copy_command = matches!(command, "model.run" | "script.run" | "task.run" | "notebook.run") && s.policy_user();
            if copy_command {
                // The native copy of a model, script, task or notebook may read through several
                // tools. Bind the original session's runtime stores, including web logins, before
                // that copy exists.
                #[cfg(not(target_arch = "wasm32"))]
                crate::service_logins::adopt_held(s);
                let mut node = (*op.node).clone();
                node.auth = Some(Arc::new(super::scope::RuntimeAccounts::capture(s)?));
                op.node = Arc::new(node);
            }
            let node = op.node.clone();
            let mut owner = s.continuation_for(node.clone())?;
            if copy_command {
                owner.accounts = s.policy_accounts();
                owner.s3 = Some(vec![crate::render::rustgis_tiles::s3::account_identity()?]);
            }
            owner.check()?;
            let current = owner.clone();
            let still = Arc::new(move || current.check().is_ok());
            s.with_node(node, |s| crate::render::rustgis_tiles::cache::with_still(still, || crate::cmd::reads::prepare(s, op, owner)))
        })(self)
    }
    /// Lands only the original read invocation; no result can be claimed by another command.
    pub(crate) fn finish_read(&mut self, read: crate::cmd::reads::Read) -> CmdResult {
        #[cfg(not(target_arch = "wasm32"))]
        let read = match read.into_export() {
            Ok((started, wrote)) => return crate::cmd::exports::export_land(self, started, wrote),
            Err(read) => *read,
        };
        let crate::cmd::reads::Read { op, owner, source, ready, inputs, mut room, mut reservation, .. } = read;
        // History set aside for the edit's copy goes back if the edit fails or never copied, while
        // nothing else has changed the history since (#2431).
        let mut in_place = room.as_ref().is_some_and(|room| room.stamp == self.history_stamp());
        let (command, params) = match op.op() {
            CommandOp::Registered { spec, params } => (spec.id, params.clone()),
            _ => return Err("not a registered read command".into()),
        };
        // A project's import makes a map of its own: the user's own lands whichever map is shown by
        // then, as a tool's project-wide output does, with every other check of its owner (#3120).
        // An open replaces every map, field-package rows and
        // Feature Cache's fills are project-wide, and sign-in and a plugin's environment own no map.
        let project_wide = matches!(
            command,
            "project.importArcgisPro"
                | "project.importQgis"
                | "project.open"
                | "offline.keepRows"
                | "ee.signIn"
                | "cache.fill"
                | "cache.auto"
                | "plugin.prepare"
        ) && owner.native_tool_owner();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.with_deferred_downloads(|s| {
                s.command_epilogue(command, &params, |s| {
                    rustgis_data::provenance::record(inputs);
                    if project_wide {
                        s.check_delivery_owner(&owner)?;
                        s.check_continuation_origin(&owner)?;
                    } else {
                        s.check_delivery(&owner)?;
                    }
                    if let Some(source) = &source {
                        let layer = s.map().layer(s.layer_id(&params)?).ok_or("no such layer")?;
                        if !layer.source.as_ref().is_some_and(|current| current.same_opening(source)) {
                            return Err("the live source changed since this read started".into());
                        }
                    }
                    let land = |s: &mut Session| {
                        if !owner.native_tool_owner() && *op.node != s.command_node(command, &params)? {
                            return Err("the read command changed since it was authorized".into());
                        }
                        s.read_ahead = ready;
                        s.check_read_command(&op)?;
                        if command == "raster.spectral" {
                            crate::cmd::imagery::check_spectral_landing(s, &params)?;
                        }
                        crate::cmd::surface::check_landing(s, command, &params)?;
                        let mut landing_layer = crate::cmd::surface::prepared_target(s.read_ahead.as_ref())?;
                        if crate::cmd::reads::is_layer_calculation(command, &params) {
                            landing_layer = Some(Some(s.layer_id(&params)?));
                        }
                        if let Some(target) = landing_layer {
                            s.reclaim_rooms();
                            let pending = s.room_pending();
                            let spec = s.registry.get(command).ok_or_else(|| s.unknown_command(command))?;
                            let label = spec.label;
                            if let Some(current) = s.room_for_edit(command, true, label, target, None, &params)? {
                                if pending && current.count > 0 {
                                    s.put_back(&current, true, true);
                                    return Err(format!(
                                        "{label}: not enough memory while another edit is running; retry after it finishes"
                                    ));
                                }
                                reservation = Some(s.undo_memory.reserve(current.copy));
                                s.remember_room(&current);
                                in_place = true;
                                room = Some(current);
                            }
                        }
                        // An edit without a worker copies here, when it lands.
                        let result = match room.as_ref().filter(|room| room.count > 0) {
                            Some(room) => room.landing(|| s.invoke(op, Txn::Own)),
                            None => s.invoke(op, Txn::Own),
                        };
                        if let Ok(added) = &result
                            && let Some(source) = crate::sources::added_with_result(command, &params, added)
                        {
                            s.note_source(source);
                        }
                        result
                    };
                    if project_wide { s.resume_checked(&owner, land) } else { s.resume(&owner, land) }?
                })
            })
        }));
        self.read_ahead = None;
        if let Some(room) = &room {
            let failed = !matches!(&result, Ok(Ok(_)));
            self.put_back(room, failed, in_place);
            self.forget_room(room);
        }
        drop(reservation);
        match result {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }
    /// Preserves ordinary command conditions for the admitted read's layer or table selector.
    fn check_read_command(&mut self, op: &Authorized<CommandOp>) -> Result<(), String> {
        let CommandOp::Registered { spec, params } = op.op() else { return Err("not a registered read command".into()) };
        let named = self.named_condition_layer(spec, params);
        let active = self.active_layer;
        if named.is_some() {
            self.active_layer = named;
        }
        let (blocked, table) = self.check_conditions(spec, params);
        self.active_layer = active;
        if let Some(why) = blocked.unwrap_or(Some("unavailable")) {
            return Err(self.condition_error(spec, params, why));
        }
        let target = match crate::cmd::surface::prepared_target(self.read_ahead.as_ref())? {
            Some(target) => target,
            None => self.edit_preflight_target(spec, params, named, active, table)?,
        };
        if let Some(why) = self.streamed_edit(spec.id, spec.mutates, spec.label, if table.is_some() { None } else { target }) {
            return Err(why);
        }
        Ok(())
    }
    /// Admits an export before its preparation reads any input or creates off-thread work.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn start_export(&mut self, command: &str, params: &Value) -> Result<crate::cmd::exports::ExportRun, String> {
        if self.depth > 0 || !self.policy.nodes.is_empty() || self.policy.cursor.is_some() {
            return Err("background exports can only start before handler dispatch".into());
        }
        self.capture_export(command, params).map(|(_, run)| run)
    }
    /// [`Self::start_export`], with the admitted operation, for a caller that checked where it runs.
    #[cfg(not(target_arch = "wasm32"))]
    fn capture_export(&mut self, command: &str, params: &Value) -> Result<(Authorized<CommandOp>, crate::cmd::exports::ExportRun), String> {
        let mut op = self.authorize(command, params)?;
        // Prepared outside a command: what it couldn't read as true or false is said here (#1600).
        let source = self.registry.get(command).map(|spec| spec.id);
        self.with_unread_bools(source, |s| {
            if let CommandOp::Registered { spec, params } = &op.op {
                s.open_first(spec, params, &mut op.node)?;
            }
            let node = op.node.clone();
            let run = s.with_node(node, |s| crate::cmd::exports::export_start_raw(s, &op))?;
            Ok((op, run))
        })
    }
    /// Exports own their input snapshot. Native delivery may report it after a layer/map switch;
    /// restricted delivery still binds the original live map and source identities.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn finish_export<T>(&mut self, c: &Continuation, f: impl FnOnce(&mut Session) -> T) -> Result<T, String> {
        self.check_export_delivery(c)?;
        self.resume_checked(c, f)
    }
    /// Delivers what a server already took: nothing changed here since can take it back, so an
    /// account, source or project check would only hide it. The caller is still checked, and `f` must
    /// need no login and find what it records on by an identity of its own.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn finish_sent<T>(&mut self, c: &Continuation, f: impl FnOnce(&mut Session) -> T) -> Result<T, String> {
        self.check_delivery_owner(c)?;
        self.resume_checked(c, f)
    }
    /// Exported bytes own their snapshot; a native map switch cannot retarget their delivery.
    /// Scoped delivery retains its original map, sources, accounts and live owner.
    pub(crate) fn check_export_delivery(&self, c: &Continuation) -> Result<(), String> {
        self.check_delivery_owner(c)?;
        if c.native_tool_owner() {
            self.check_continuation_accounts(c)?;
            for (key, source) in &c.sources {
                if key.get(self).is_some_and(|l| super::plan::private_source(l) != *source) {
                    return Err("the live source or account changed since this request started".into());
                }
            }
            Ok(())
        } else {
            self.check_continuation(c)
        }
    }
    /// A JSON file acknowledgment must already be executing as the captured owner.
    pub(crate) fn gp_file_owner(&self, c: &Continuation) -> Result<(), String> {
        if !self.scope().same_caller(&c.scope) {
            return Err("this run belongs to another caller".into());
        }
        self.check_export_delivery(c)
    }
    /// Distinguishes a direct native URL ingress from a handler already holding admission.
    pub(super) fn policy_has_no_operation(&self) -> bool {
        self.policy.nodes.is_empty()
    }
    /// Direct native URL requests use the same effect decision as their command ingress.
    pub(super) fn request_url_authorized(&mut self, p: &Value) -> CmdResult {
        let op = self.authorize("layer.addUrl", p)?;
        self.with_node(op.node, |s| s.enqueue_url(p))
    }
    /// The import executor's native entry admits the import before creating an internal claim.
    pub(super) fn request_import_url_authorized(&mut self, p: &Value) -> CmdResult {
        let op = self.authorize("project.importGeolibre", p)?;
        self.with_node(op.node, |s| s.request_import_url(p))
    }
    /// Native completion helpers may resume an owner only at a root ingress.
    pub(crate) fn policy_ingress_idle(&self) -> bool {
        self.policy.scopes.is_empty()
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn journal_caller(&self, id: &str) -> crate::journal::Caller {
        use crate::journal::Caller;
        if id.starts_with(rustgis_plugins::PREFIX) {
            return Caller::Plugin;
        }
        match self.policy.scopes.last().map(|s| &s.kind) {
            None | Some(Kind::User) => Caller::User,
            Some(Kind::Assistant(_)) => Caller::Assistant,
            Some(Kind::Agent { .. }) => Caller::Agent,
            Some(Kind::Plugin { .. }) => Caller::Plugin,
            Some(Kind::Item { .. } | Kind::Peer) => Caller::Imported,
        }
    }
    /// Whether the active scope is an agent's ([`Kind::is_agent`]).
    pub(crate) fn policy_agent(&self) -> bool {
        self.policy.scopes.last().is_some_and(|s| s.kind.is_agent())
    }
    /// Whether the active scope's calls are a model's own ([`Kind::model_written`]): refused,
    /// rather than run without them, when they give keys a command or tool doesn't read.
    pub(crate) fn policy_model_written(&self) -> bool {
        self.policy.scopes.last().is_some_and(|s| s.kind.model_written())
    }
    /// Whether the command running now is the root operation (not a step of a task, script,
    /// notebook or plugin, and not a nested call made by another command's code).
    pub(crate) fn policy_top_level(&self) -> bool {
        self.policy.nodes.len() == 1 && self.depth == 1 && !self.task_running
    }
    /// Only the native user scope may record executable-content provenance.
    pub(crate) fn policy_user(&self) -> bool {
        self.policy.scopes.last().is_none_or(|s| matches!(s.kind, Kind::User))
    }

    /// The input state admitted for this Earth Engine request, including a signed-out session.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn earth_engine_sign_in(&self) -> Option<&Value> {
        self.policy
            .nodes
            .last()
            .filter(|n| matches!(n.id(), "ee.add" | "ee.composite" | "ee.renew"))?
            .places
            .iter()
            .find_map(|v| v.get("earthEngineSignIn"))
    }

    /// Whether a plugin's authority is in the active scope: one of its commands, or what its
    /// session program asks between them, through any item it runs.
    pub(crate) fn policy_plugin(&self) -> bool {
        /// Looks through item narrowing for a plugin.
        fn plugin(kind: &Kind) -> bool {
            match kind {
                Kind::Plugin { .. } => true,
                Kind::Item { within, .. } => plugin(within),
                _ => false,
            }
        }
        self.policy.scopes.last().is_some_and(|s| plugin(&s.kind))
    }
    /// Whether the active scope may exercise reserved connection/account authority.
    pub(crate) fn policy_allows_reserved(&self) -> bool {
        self.scope().kind.allows_reserved(self.policy.nodes.last().map(|n| &**n))
    }
    /// Whether the call running is the user's own native dispatch (no named ingress scope), not an
    /// Assistant's, agent's, plugin's or other caller's, whatever it was allowed or approved.
    pub(crate) fn policy_caller_is_user(&self) -> bool {
        matches!(self.scope().kind, Kind::User)
    }
    /// Inherits the current named scope; absence is the documented trusted native convention.
    fn scope(&self) -> Scope {
        self.policy.scopes.last().cloned().unwrap_or_else(Scope::user)
    }
    /// Named untrusted ingress. Cannot be used to widen an existing scope, including on panic.
    pub fn with_scope<T>(&mut self, scope: Scope, f: impl FnOnce(&mut Session) -> T) -> Result<T, String> {
        if !self.policy.scopes.is_empty() {
            return Err("an ingress scope cannot be nested or widened".into());
        }
        scope.check(super::Effects::NONE)?;
        self.in_scope(scope, f)
    }
    /// Restores scope depth after success, refusal or an unwinding handler panic.
    fn in_scope<T>(&mut self, scope: Scope, f: impl FnOnce(&mut Session) -> T) -> Result<T, String> {
        let n = self.policy.scopes.len();
        let actor = std::mem::replace(&mut self.actor, scope.actor());
        self.policy.scopes.push(scope);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self)));
        self.policy.scopes.truncate(n);
        self.actor = actor;
        match r {
            Ok(r) => Ok(r),
            Err(p) => std::panic::resume_unwind(p),
        }
    }
    /// Runs what a session plugin's program asks between its commands with the plugin's own
    /// authority, as its commands run: the exact load, still current, narrowing the scope the app
    /// is in (none at the frame's root, the trusted native convention).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn as_session_plugin<T>(
        &mut self,
        plugin: Arc<rustgis_plugins::Plugin>,
        f: impl FnOnce(&mut Session) -> T,
    ) -> Result<T, String> {
        if !rustgis_plugins::is_current(&plugin) {
            return Err("the plugin was disabled, updated or removed".into());
        }
        self.narrowed(Narrow::Plugin(super::plan::PluginPin(plugin)), f)
    }
    /// Intersects nested plugin/item authority with its initiating scope.
    pub(crate) fn narrowed<T>(&mut self, to: Narrow, f: impl FnOnce(&mut Session) -> T) -> Result<T, String> {
        let mut scope = self.scope();
        scope.kind = match to {
            Narrow::Plugin(pin) => Kind::Plugin { pin, within: Box::new(scope.kind) },
            Narrow::Item { kind, name } => Kind::Item { kind, name, within: Box::new(scope.kind) },
        };
        self.in_scope(scope, f)
    }
    /// Read-only planning and the one engine decision for this call.
    pub fn review(&self, scope: &Scope, call: &Call) -> Outcome {
        let result = (|| {
            // A model's call or script with keys it doesn't read is refused before anyone is asked
            // about it.
            if scope.kind.model_written() {
                let refused = match &call.kind {
                    CallKind::Command { id, params } => self.unread_refusal(id, params),
                    CallKind::Script(script) => self.unread_script_refusal(script),
                    CallKind::Adapter { .. } => None,
                };
                if let Some(refused) = refused {
                    return Err(refused);
                }
            }
            let node = self.call_node(scope, call)?;
            let context = DecisionContext::default();
            let full_access = scope.access_level() == Some(AssistantAccess::Full);
            let (plan, decision) = if node.decision_with(self, scope, &context)? == Decision::Allow {
                if !preflights_automation(scope, &node) {
                    return Ok(Outcome::Allowed);
                }
                let Some((plan, decision)) = self.plan_assistant_workflow(scope, call, &context)? else { return Ok(Outcome::Allowed) };
                if decision == Decision::Allow {
                    return Ok(Outcome::Allowed);
                }
                (plan, decision)
            } else {
                let plan = self.plan(scope, call)?;
                let decision = plan.root.decision_with(self, scope, &context)?;
                (plan, decision)
            };
            /// Finds imports whose operations cannot be enumerated before external content is read.
            fn generated(n: &Node) -> Option<&str> {
                if n.generated {
                    return Some(n.id());
                }
                n.children.iter().find_map(generated)
            }
            if let Some(id) = generated(&plan.root) {
                return Err(format!(
                    "{}; RustGIS can't show its operations before reading it; import it yourself",
                    match id {
                        "project.importArcgisPro" => "it reads files named by an ArcGIS Pro document",
                        "project.importQgis" => "it adds the files and web addresses a QGIS project names",
                        "map.import" => "it adds the files and web addresses a map file names",
                        _ => "it adds the files and web addresses a GeoLibre project names",
                    }
                ));
            }
            // Not a call the command refuses whatever the user answers. A connected agent isn't asked
            // about an exclusion alone, but its script's card shows each one in it.
            if scope.kind.model_written() {
                plan.root.exclusions_asked()?;
                // Only for the call itself: in a script, an earlier step can change which layer has the name.
                if let CallKind::Command { id, params } = &call.kind
                    && super::decide::users_word(id)
                {
                    crate::attention::exclusions::vector_layer(self, params)?;
                }
            }
            // The user approves the words saved as theirs, so they must see all of them.
            if scope.kind.model_written() && plan.root.masks_reason() {
                let why = "the reason holds what looks like a password, key or web address query, which the approval card hides, so \
                           the user couldn't see all of what is saved as theirs; give the reason without it";
                return Err(why.into());
            }
            let review = plan.review(decision == Decision::Remember, full_access)?;
            #[cfg(not(target_arch = "wasm32"))]
            let plan = {
                let mut plan = plan;
                plan.root.guard_opens(&context, scope);
                plan
            };
            Ok(Outcome::NeedsApproval(Pending { plan: Arc::new(plan), review: Box::new(review), request: call.request.clone() }))
        })();
        // The assistant's GeoLibre run in the web app before the tools are loaded names no tool:
        // said so, as a plugin's is (#3890).
        result.unwrap_or_else(|e| match (&scope.kind, &call.kind, rustgis_data::error::ErrorCode::from_message(&e)) {
            (Kind::Assistant(_), CallKind::Command { id, params }, Some(rustgis_data::error::ErrorCode::UnknownTool)) => {
                Outcome::Refused(crate::cmd::plugins::geolibre_runs::unloaded_in_app(self, id, params).unwrap_or(e))
            }
            _ => Outcome::Refused(e),
        })
    }

    /// Starts the assistant's `gp.run` of a GeoLibre tool in the web app (#3890), whose runner
    /// answers on a later turn: admitted as the call would run, with its one-use approval, and its
    /// parameters checked and input files staged as the Tools pane's are
    /// ([`crate::cmd::gp::external_start`]). The app runs it as it runs a plugin command's, then
    /// hands back the runner's answer ([`Session::geolibre_call_landed`]) or its Cancel
    /// ([`Session::geolibre_call_cancelled`]).
    pub fn start_scoped_geolibre_run(
        &mut self,
        scope: Scope,
        call: &Call,
        permit: Option<Permit>,
    ) -> Result<crate::cmd::plugins::geolibre_runs::LeftRun, String> {
        if self.depth > 0 || !self.policy.nodes.is_empty() || self.policy.cursor.is_some() || !self.policy.scopes.is_empty() {
            return Err("a GeoLibre run can only start before handler dispatch".into());
        }
        let CallKind::Command { id, params } = &call.kind else { return Err("only gp.run can start a GeoLibre run".into()) };
        if !crate::cmd::plugins::geolibre_runs::runs_in_app(self, id, params) {
            return Err("only gp.run of a GeoLibre tool in the web app is left to its runner".into());
        }
        let start = |s: &mut Session| {
            let op = s.authorize(id, params)?;
            s.with_node(op.node, |s| crate::cmd::plugins::geolibre_runs::start_for_call(s, params))
        };
        match permit {
            Some(p) => {
                if p.request != call.request {
                    return Err("this approval belongs to another request".into());
                }
                self.run_plan_with(scope, p.plan, call, start)
            }
            None => self.with_scope(scope, start)?,
        }
    }
    /// Full access may fall back to stage checks at the byte limit. Project folder needs a complete plan.
    fn plan_assistant_workflow(&self, scope: &Scope, call: &Call, context: &DecisionContext) -> Result<Option<(Plan, Decision)>, String> {
        match self.plan(scope, call) {
            Ok(plan) => {
                let decision = plan.root.decision_with(self, scope, context)?;
                Ok(Some((plan, decision)))
            }
            Err(super::plan::PlanError::TooLarge) if scope.access_level() == Some(AssistantAccess::Full) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
    /// Consumes one displayed approval after checking its queued request identity.
    pub fn run_permitted(&mut self, scope: Scope, permit: Permit, call: &Call) -> RunResult {
        if permit.request != call.request {
            return Err("this approval belongs to another request".into());
        }
        self.run_plan(scope, permit.plan, call)
    }
    /// Reuses consent only when the entire current operation equals the remembered plan.
    pub fn run_remembered(&mut self, scope: Scope, remembered: &Remembered, call: &Call) -> RunResult {
        if remembered.plan.decision(self, &scope)? != Decision::Remember {
            return Err("this operation needs a new approval".into());
        }
        self.run_plan(scope, remembered.plan.clone(), call)
    }
    /// Replans before any effect and consumes ordered frozen nodes during execution.
    fn run_plan(&mut self, scope: Scope, plan: Arc<Plan>, call: &Call) -> RunResult {
        self.run_plan_with(scope, plan, call, |s| s.run_call(call))
    }
    /// Shared exact-plan entry for command execution and one-use adapter capture.
    fn run_plan_with<T, E: From<String>>(
        &mut self,
        scope: Scope,
        plan: Arc<Plan>,
        call: &Call,
        f: impl FnOnce(&mut Session) -> Result<T, E>,
    ) -> Result<T, E> {
        if !self.policy.scopes.is_empty() || self.policy.cursor.is_some() {
            return Err("an approval cannot widen a nested scope".to_string().into());
        }
        let current = self.plan(&scope, call).map_err(String::from)?;
        if *plan != current {
            return Err("changed since you approved it; ask again".to_string().into());
        }
        // Recheck live denial at use, without turning the approval into another policy setting.
        plan.decision(self, &scope)?;
        let designated = plan.designated.clone();
        self.policy.cursor = Some(Cursor {
            plan: plan.clone(),
            frames: vec![(vec![plan.root.clone()], 0)],
            designated,
            outputs: Default::default(),
            made_layers: Vec::new(),
            made_tables: Vec::new(),
        });
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.with_scope(scope, f)));
        self.policy.cursor = None;
        match r {
            Ok(r) => r?,
            Err(p) => std::panic::resume_unwind(p),
        }
    }
    /// Captures one adapter's original authority and generation before handing it to a queue.
    pub fn defer(&mut self, scope: Scope, call: &Call, permit: Option<Permit>) -> Result<super::Deferred, String> {
        if !matches!(call.kind, CallKind::Adapter { .. }) {
            return Err("only an adapter can defer its completion".into());
        }
        let start = |s: &mut Session| {
            let node = s.call_node(&s.scope(), call)?;
            let node = s.admit(node)?;
            s.with_node(node, |s| s.continuation().map(super::Deferred))
        };
        match permit {
            Some(p) => {
                if p.request != call.request {
                    return Err("this approval belongs to another request".into());
                }
                self.run_plan_with(scope, p.plan, call, start)
            }
            None => self.with_scope(scope, start)?,
        }
    }
    /// Consumes a stored completion at its real landing; root UI delivery may resume its owner.
    pub fn finish_deferred<T>(&mut self, completion: super::Deferred, f: impl FnOnce(&mut Session) -> T) -> Result<T, String> {
        self.check_delivery(&completion.0)?;
        if let Op::Adapter(what @ ("snapshot" | "view_map")) = &completion.0.node.op {
            // These callbacks render the live map, rather than an owned export snapshot.
            let call = Call::adapter(what, completion.0.node.effects, completion.0.node.params.clone());
            if *completion.0.node != self.call_node(&completion.0.scope, &call)? {
                return Err("the map sources changed since this image request was approved".into());
            }
        }
        self.resume(&completion.0, f)
    }
    /// Executes a call already admitted by its ingress scope; Ask at dispatch still refuses.
    pub fn run_scoped(&mut self, scope: Scope, call: &Call) -> RunResult {
        self.with_scope(scope, |s| s.run_call(call))?
    }
    /// Dispatches command, script or adapter vehicles without promoting their ingress.
    fn run_call(&mut self, call: &Call) -> RunResult {
        match &call.kind {
            CallKind::Command { id, params } => self.run_detailed(id, params),
            // Neither is a registered command: what it reaches is its lines' to declare.
            _ => self.run_attempt("", &Value::Null, |s| s.run_vehicle(call)),
        }
    }
    /// Runs a script or adapter, the vehicles that aren't commands themselves.
    fn run_vehicle(&mut self, call: &Call) -> CmdResult {
        match &call.kind {
            CallKind::Command { .. } => Err("a command runs by its id".into()),
            CallKind::Script(script) => {
                // A model's script is refused whole before policy or line 1 runs, matching commands.
                if self.policy_model_written()
                    && let Some(why) = self.unread_script_refusal(script)
                {
                    return Err(why);
                }
                // The MCP vehicle is not the reserved script.run command; its lines use the seam.
                let node = self.call_node(&self.scope(), call)?;
                let decision = node.decision(self, &self.scope())?;
                if self.policy.cursor.is_none() && decision != Decision::Allow {
                    return Err(super::decide::unasked(self, &self.scope(), &node, &DecisionContext::default()));
                }
                let node = self.admit(node)?;
                // Its lines run nested: what they couldn't read as true or false is said here (#1600).
                let result = self.with_unread_bools(Some("script.run"), |s| {
                    s.with_node(node, |s| {
                        s.guarded("Run Script", true, |s| crate::cmd::workflows::run_script_as(s, &json!({"script":script}), true))
                    })
                });
                #[cfg(not(target_arch = "wasm32"))]
                self.sync_live_postgis();
                // Not a command, so no `command_epilogue`: its lines' declaration check is raised here.
                #[cfg(any(test, feature = "declaration-check"))]
                if self.depth == 0 {
                    let broken = self.declaration_broken.take();
                    assert!(broken.is_none(), "{}", broken.unwrap_or_default());
                }
                result
            }
            CallKind::Adapter { .. } => {
                let node = self.call_node(&self.scope(), call)?;
                let decision = node.decision(self, &self.scope())?;
                if self.policy.cursor.is_none() && decision != Decision::Allow {
                    return Err(super::decide::unasked(self, &self.scope(), &node, &DecisionContext::default()));
                }
                let node = self.admit(node)?;
                self.with_node(node, |_| Ok(Value::Null))
            }
        }
    }
    /// Checks live authority, ordered operation, effective params and bound targets at each stage.
    fn admit(&mut self, mut node: Node) -> Result<Arc<Node>, String> {
        let scope = self.scope();
        let context = DecisionContext::default();
        let decision = node.decision_with(self, &scope, &context)?;
        if self.policy.cursor.is_none() && decision == Decision::Allow && preflights_automation(&scope, &node) {
            let call = match &node.op {
                Op::Command(spec) => Call::command(spec.id, node.params.clone()),
                Op::Adapter("script") => Call::script(node.params.get("script").and_then(Value::as_str).ok_or("script is required")?),
                _ => return Err("this operation's steps cannot be planned".into()),
            };
            if let Some((plan, decision)) = self.plan_assistant_workflow(&scope, &call, &context)?
                && decision != Decision::Allow
            {
                return Err(super::decide::unasked(self, &scope, &plan.root, &context));
            }
        }
        let current_sources = self
            .project
            .maps
            .iter()
            .flat_map(|m| m.layers.iter().map(move |l| (LayerKey::of(m, l), super::plan::private_source(l))))
            .collect::<Vec<_>>();
        let selected = self
            .selected_layers()
            .into_iter()
            .chain(self.active_layer)
            .filter_map(|id| self.map().layer(id))
            .map(|l| LayerKey::of(self.map(), l))
            .collect::<Vec<_>>();
        let layers = self.map().layers.iter().map(|l| (l.name.clone(), LayerKey::of(self.map(), l))).collect::<Vec<_>>();
        let tables = self.project.tables.iter().map(|t| (t.dataset.name.clone(), t.id)).collect::<Vec<_>>();
        let expected = self.policy.cursor.as_ref().and_then(|c| c.frames.last()).and_then(|(n, at)| n.get(*at)).cloned();
        // A composite may not replace a later item's code (or its own next cell) after review.
        for n in self.policy.nodes.iter().map(Arc::as_ref).chain(expected.as_ref()) {
            if let Some((kind, name, trusted, content)) = &n.item {
                let graph = *kind == "model" && n.params.get("graph").is_some_and(|g| !g.is_null());
                let current = if graph { n.params.get("graph").cloned() } else { self.item_content(kind, name) };
                if current.as_ref() != Some(content) || (!graph && self.item_trusted(kind, name) != *trusted) {
                    return Err("the task, notebook or model changed since approval; ask again".into());
                }
            }
        }
        let mut wanted = expected.as_ref().map(|n| n.params.clone()).unwrap_or(Value::Null);
        if let Some(expected) = &expected {
            for wire in &expected.wires {
                let mut names = Vec::new();
                for from in &wire.from {
                    let from = match from {
                        OutputRef::Node(n) => self
                            .policy
                            .cursor
                            .as_ref()
                            .and_then(|c| c.outputs.get(n))
                            .ok_or("the model's earlier node made no layer or table")?,
                        other => other,
                    };
                    let name = match from {
                        OutputRef::ExistingLayer(key) => layers.iter().find(|(_, n)| n == key).map(|(name, _)| name),
                        OutputRef::ExistingTable(id) => tables.iter().find(|(_, n)| n == id).map(|(name, _)| name),
                        OutputRef::Node(_) => None,
                    }
                    .ok_or("the model's wired output no longer exists")?;
                    names.push(name.clone());
                }
                wanted[&wire.key] = json!(names.join(";"));
                // The wire is a data target, never an externally chosen place.
                node.places.retain(|v| v.get(&wire.key).is_none());
            }
        }
        let opened = self.opened;
        let map = self.map().instance_id();
        let accounts = self.policy_accounts();
        let s3 = crate::render::rustgis_tiles::s3::connections();
        if let Some(cursor) = &mut self.policy.cursor {
            if opened != cursor.plan.opened {
                return Err("the project or active map changed since approval".into());
            }
            if cursor.plan.accounts != accounts || cursor.plan.s3 != s3 {
                return Err("the live source or account changed since approval".into());
            }
            let (nodes, at) = cursor.frames.last_mut().ok_or("the approved plan has finished")?;
            let expected = nodes.get(*at).ok_or("an unplanned operation was requested; ask again")?;
            if map != expected.context {
                return Err("the active map does not match this approved stage".into());
            }
            if expected.op != node.op || wanted != node.params || expected.effects != node.effects || expected.places != node.places {
                return Err("changed since you approved it; ask again".into());
            }
            for target in &expected.targets {
                match target {
                    Target::Default { active, .. } => {
                        if expected
                            .effects
                            .iter()
                            .any(|e| matches!(e, super::Effect::Files | super::Effect::Network | super::Effect::Plugin))
                            && selected.iter().any(|key| {
                                cursor.plan.sources.iter().find(|(k, _)| k == key).is_some_and(|old| !current_sources.contains(old))
                            })
                        {
                            return Err("the default layer's private source changed since approval".into());
                        }
                        if selected.iter().any(|key| !cursor.designated.contains(key) && !cursor.made_layers.contains(key)) {
                            return Err("this step acts on whichever layer an earlier step left active; name the layer in the step".into());
                        }
                        if self.active_layer.is_none() && active.is_some() {
                            return Err("the planned default layer no longer exists; name the layer in the step".into());
                        }
                    }
                    Target::Layer { key, source } => {
                        if !node
                            .targets
                            .iter()
                            .any(|t| matches!(t,Target::Layer{key:now,source:now_source}if now==key && source==now_source))
                        {
                            return Err("the step's layer changed since approval".into());
                        }
                        cursor.designated.push(*key);
                    }
                    Target::Table { id, source } => {
                        if !node.targets.iter().any(|t| matches!(t,Target::Table{id:now,source:now_source}if now==id && source==now_source))
                        {
                            return Err("the step's table changed since approval".into());
                        }
                    }
                    Target::Map(_) | Target::TimeSources(_) | Target::LayerInMap { .. } => {
                        if !node.targets.contains(target) {
                            return Err("the step's map or time source changed since approval".into());
                        }
                        if let Target::LayerInMap { map, id, instance, .. } = target {
                            cursor.designated.push(LayerKey { map: *map, id: *id, instance: *instance });
                        }
                    }
                    Target::MadeLayer { map, name } => {
                        if !layers
                            .iter()
                            .any(|(n, key)| n.eq_ignore_ascii_case(name) && key.map == *map && cursor.made_layers.contains(key))
                        {
                            return Err("the planned output layer was not made by this run".into());
                        }
                    }
                    Target::ProducedDataset { producer, map, .. } => {
                        let matches = match cursor.outputs.get(producer) {
                            Some(OutputRef::ExistingLayer(key)) if key.map == *map => {
                                node.targets.iter().any(|t| matches!(t, Target::Layer { key: now, .. } if now == key))
                            }
                            Some(OutputRef::ExistingTable(id)) => {
                                node.targets.iter().any(|t| matches!(t, Target::Table { id: now, .. } if now == id))
                            }
                            _ => false,
                        };
                        if !matches {
                            return Err("the planned dataset was not produced by its approved tool".into());
                        }
                    }
                    Target::MadeDataset { map, name } => {
                        let layer = self
                            .project
                            .maps
                            .iter()
                            .find(|m| m.instance_id() == *map)
                            .and_then(|m| m.layer_by_name(name).map(|l| LayerKey::of(m, l)));
                        let made = match layer {
                            Some(key) => cursor.made_layers.contains(&key),
                            None => crate::project::find_table(&self.project.tables, name)
                                .and_then(|i| self.project.tables.get(i))
                                .is_some_and(|t| t.id > cursor.plan.last_table && cursor.made_tables.contains(&t.id)),
                        };
                        if !made {
                            return Err("the planned dataset was not made by this run".into());
                        }
                    }
                    Target::MadeTable(name) => {
                        if !crate::project::find_table(&self.project.tables, name)
                            .and_then(|i| self.project.tables.get(i))
                            .is_some_and(|t| t.id > cursor.plan.last_table && cursor.made_tables.contains(&t.id))
                        {
                            return Err("the planned output table was not made by this run".into());
                        }
                    }
                }
            }
            *at += 1;
            node = expected.clone();
        } else if decision != Decision::Allow {
            return Err(super::decide::unasked(self, &scope, &node, &context));
        }
        // Plugins reach only the internet: so does every command one runs that connects.
        if node.effects.contains(super::Effect::Network) {
            self.hold_plugin_addresses(&node.params)?;
        }
        // A step approved while its files were outside RustGIS's own folders keeps the guard its
        // review fixed, wherever they lead now ([`Node::guard_opens`]).
        #[cfg(not(target_arch = "wasm32"))]
        {
            let approved = node.open_guard.0.take();
            node.open_guard = super::plan::OpenGuard(super::decide::open_guard(&context, &scope, &node, approved));
        }
        Ok(Arc::new(node))
    }
    /// Keeps the admitted node, synchronous request predicate and open guard through nested execution; restores them on panic.
    fn with_node<T>(&mut self, node: Arc<Node>, f: impl FnOnce(&mut Session) -> Result<T, String>) -> Result<T, String> {
        // The command run, or the tool `gp.run` runs, names it; not a step of a script or a task
        // (a command run by another is deeper than the first).
        let names = self.depth <= 1
            && match self.policy.nodes.as_slice() {
                [] => true,
                [run] => run.id() == "gp.run" && matches!(node.op, Op::Tool(_)),
                _ => false,
            };
        if names {
            self.attempt.layer = node.only_layer();
            if let Op::Tool(pin) = &node.op {
                self.attempt.tool = Some(pin.spec().name.into());
            }
        }
        self.attempt.began = true;
        self.attempt.reach = self.attempt.reach.union(node.effects);
        let before_layers = self.project.maps.iter().flat_map(|m| m.layers.iter().map(move |l| LayerKey::of(m, l))).collect::<Vec<_>>();
        let before_tables = self.project.tables.iter().map(|t| t.id).collect::<Vec<_>>();
        let continuation = (!matches!(self.scope().kind, Kind::User)).then(|| self.continuation_for(node.clone())).transpose()?;
        let depth = self.policy.nodes.len();
        self.policy.nodes.push(node.clone());
        if let Some(cursor) = &mut self.policy.cursor {
            cursor.frames.push((node.children.clone(), 0));
        }
        let still = continuation.map(|c| Arc::new(move || c.check().is_ok()) as crate::render::rustgis_tiles::cache::Still);
        // A file its admission let through is checked again as it is opened, in place of any
        // check of an enclosing operation's (#4005).
        let guard = node.open_guard.0.clone();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // Plugins reach only the internet: so does every request a command one runs makes,
            // whether it declares Network directly or reads a file that names web addresses.
            let held = self.plugin_held();
            // A scope without reserved authority never signs with the session's connections. A
            // script is only the order its commands run in: each of them is held to what it was
            // approved for, so one approved for connections signs and its siblings don't.
            let unsigned = !self.policy_allows_reserved() && !matches!(node.op, Op::Adapter("script"));
            rustgis_data::open_guard::with_guard(guard, || {
                crate::render::rustgis_tiles::cache::with_optional_still(still, || {
                    crate::render::rustgis_tiles::cache::held_to_public(held, || {
                        crate::render::rustgis_tiles::cache::without_implicit_signing(unsigned, || f(self))
                    })
                })
            })
        }));
        let complete =
            if let Some(cursor) = &mut self.policy.cursor { cursor.frames.pop().is_none_or(|(n, at)| n.len() == at) } else { true };
        if let Some(cursor) = &mut self.policy.cursor {
            cursor.made_layers.extend(
                self.project
                    .maps
                    .iter()
                    .flat_map(|m| m.layers.iter().map(move |l| LayerKey::of(m, l)))
                    .filter(|key| !before_layers.contains(key)),
            );
            cursor.made_tables.extend(self.project.tables.iter().map(|t| t.id).filter(|id| !before_tables.contains(id)));
        }
        self.policy.nodes.truncate(depth);
        match r {
            Ok(Ok(_)) if !complete => Err("the approved plan did not run all its frozen steps".into()),
            Ok(r) => r,
            Err(p) => std::panic::resume_unwind(p),
        }
    }
    /// Executes only the engine-held download owner and its original address.
    pub(super) fn run_url_completion(&mut self, id: u64, command: &str, params: &Value) -> CmdResult {
        let c = self.claim_for(id).ok_or("no claimed download with that id")?;
        self.continuation_owner(&c)?;
        let params = self.download_params(id, params, command == "layer.addUrl")?;
        let spec = *self.registry.get(command).ok_or("no URL completion command")?;
        let op = Authorized { op: CommandOp::Registered { spec, params: params.clone() }, node: c.node.clone() };
        self.invoke(op, Txn::Own)
    }
    /// Resolves the command once or retrieves a restricted owner-only completion token.
    pub(crate) fn authorize(&mut self, id: &str, params: &Value) -> Result<Authorized<CommandOp>, String> {
        // Every way in (a background raster or export, a read ahead, a completion) refuses a
        // command of an extension that is off, as `Session::run` does: the one asked for, and
        // the one a completion finishes.
        if let Some(why) = self.extensions().blocks(id) {
            // Only its own completion may release the raster, as `finish_raster` does.
            if let Some(run) = params.get("ran").and_then(Value::as_u64)
                && let Some(c) = self.work.raster_results.iter().find(|(n, _)| *n == run).and_then(|(_, m)| m.continuation.as_ref())
                && c.node.id() == id
                && self.check_delivery_owner(c).is_ok()
            {
                self.work.raster_results.retain(|(n, _)| *n != run);
            }
            return Err(why);
        }
        // A plugin's GeoLibre run in the web app before the tools are loaded names no tool: said
        // so (#3890), rather than as a tool no one published, after checking the permissions a
        // GeoLibre run needs so permission errors still come first.
        let op = self.authorize_unchecked(id, params).map_err(|e| match rustgis_data::error::ErrorCode::from_message(&e) {
            Some(rustgis_data::error::ErrorCode::UnknownTool) => {
                if let Some(hint) = crate::cmd::plugins::geolibre_runs::unloaded(self, id, params) {
                    match self.host_effect(super::Effects::NONE.with(super::Effect::Edits).with(super::Effect::Files), "gp.run") {
                        Ok(()) => hint,
                        Err(perm) => perm,
                    }
                } else {
                    e
                }
            }
            _ => e,
        })?;
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(check) = &self.journal_replay
            && journal_external(&op.node, check.inputs.is_some() && self.depth == 0 && id == "layer.addData")
        {
            return Err(JOURNAL_EXTERNAL.into());
        }
        if let Some(why) = self.extensions().blocks(op.node.id()) {
            return Err(why);
        }
        Ok(op)
    }
    /// [`Self::authorize`] before the extension check.
    fn authorize_unchecked(&mut self, id: &str, params: &Value) -> Result<Authorized<CommandOp>, String> {
        // The command runs on the paths its node was checked with ([`Session::given_paths`]).
        let resolved = self.given_paths(self.policy_agent(), id, params)?;
        let (given, params) = (params, &*resolved);
        if let Some(id_of_run) = params.get("ran").and_then(Value::as_u64)
            && let Some(c) = self.work.raster_results.iter().find(|(n, _)| *n == id_of_run).and_then(|(_, m)| m.continuation.clone())
        {
            self.continuation_owner(&c)?;
            if id != c.node.id() {
                return Err("that run made another command's raster".into());
            }
            if params.as_object().is_none_or(|p| {
                p.iter().any(|(key, value)| {
                    // As given too: a relative path resolves elsewhere once the project is saved mid-run.
                    key != "ran" && c.node.params.get(key) != Some(value) && c.node.params.get(key) != given.get(key)
                })
            }) {
                return Err("the raster completion's command or parameters changed".into());
            }
            let mut original = c.node.params.clone();
            original["ran"] = json!(id_of_run);
            let Op::Command(spec) = &c.node.op else { return Err("not a raster command continuation".into()) };
            return Ok(Authorized { op: CommandOp::Registered { spec: *spec, params: original }, node: c.node.clone() });
        }

        if id == "layer.addDownload"
            && let Some(key) = params.get("id").and_then(Value::as_u64)
            && let Some(c) = self.claim_for(key)
        {
            self.continuation_owner(&c)?;
            let params = self.download_params(key, params, false)?;
            let spec = *self.registry.get(id).ok_or("no download completion command")?;
            return Ok(Authorized { op: CommandOp::Registered { spec, params: params.clone() }, node: c.node.clone() });
        }
        if id == "gp.finish"
            && let Some(run_id) = params.get("id").and_then(Value::as_u64)
            && let Some(r) = self.pending.iter().find(|r| r.id == run_id)
        {
            self.check_gp_finish(&r.continuation, crate::cmd::gp::landing(&r.result))?;
            let spec = *self.registry.get(id).ok_or("no tool completion command")?;
            return Ok(Authorized { op: CommandOp::Registered { spec, params: params.clone() }, node: r.continuation.node.clone() });
        }
        if id == "gp.fileDelivered"
            && let Some(run_id) = params.get("id").and_then(Value::as_u64)
            && let Some(r) = self.file_outputs.iter().find(|r| r.id == run_id)
        {
            self.gp_file_owner(&r.continuation)?;
            let spec = *self.registry.get(id).ok_or("no file completion command")?;
            return Ok(Authorized { op: CommandOp::Registered { spec, params: params.clone() }, node: r.continuation.node.clone() });
        }
        let node = self.command_node(id, params)?;
        let node = self.admit(node)?;
        let op = match &node.op {
            Op::Command(spec) => CommandOp::Registered { spec: *spec, params: params.clone() },
            Op::Plugin(cmd, pin) => CommandOp::Plugin { cmd: cmd.clone(), pin: pin.clone(), params: params.clone() },
            _ => return Err("not a command".into()),
        };
        Ok(Authorized { op, node })
    }
    /// Pins schema/runner/load and effective parameters before granting a raw tool token.
    pub(crate) fn authorize_tool(&mut self, tool: &str, params: &Value) -> Result<Authorized<ToolOp>, String> {
        let node = self.tool_node(tool, params)?;
        // Taken now, so a layer an earlier step of an approved plan made is found. A choice is read
        // as the tool reads it; one it refuses is refused below, once admitted.
        let resolved = match &node.op {
            Op::Tool(pin) => pin.resolved.resolve_params(params).ok(),
            _ => None,
        };
        let credits = self.inputs_credits(&node, resolved.as_ref().unwrap_or(params));
        let node = self.admit(node)?;
        let Op::Tool(pin) = &node.op else { return Err("not a tool".into()) };
        Ok(Authorized { op: ToolOp { pin: pin.clone(), params: pin.resolved.resolve_params(params)?, credits }, node })
    }
    /// The synthetic clicked-point input uses only the builtin captured by its command plan.
    pub(crate) fn point_tool(&self, params: &Value) -> Result<Authorized<ToolOp>, String> {
        let node = self.policy.nodes.last().cloned().ok_or("a point buffer needs its admitted command")?;
        if node.id() != "gp.bufferPoint" {
            return Err("not a point buffer command".into());
        }
        let pin = node.fixed_tool.as_ref().ok_or("the command has no captured buffer tool")?;
        pin.current()?;
        Ok(Authorized { op: ToolOp { pin: pin.clone(), params: pin.resolved.resolve_params(params)?, credits: Vec::new() }, node })
    }
    /// Runs a pinned tool and records symbolic output identities for later frozen wires.
    pub(crate) fn invoke_tool(&mut self, op: Authorized<ToolOp>, control: &Arc<rustgis_analysis::control::Control>) -> CmdResult {
        self.invoke_tool_with(op, control, &crate::cmd::gp::RunOpts::default()).map(|(value, _)| value)
    }
    /// [`Self::invoke_tool`] applied as `opts` says (a batch item), returning the run's messages.
    pub(crate) fn invoke_tool_with(
        &mut self,
        op: Authorized<ToolOp>,
        control: &Arc<rustgis_analysis::control::Control>,
        opts: &crate::cmd::gp::RunOpts,
    ) -> Result<(Value, crate::cmd::gp::ToolMessages), String> {
        let node = op.node.clone();
        let number = node.number;
        let result = self.with_node(node, |s| crate::cmd::gp::execute(s, op, control, opts));
        // A tool run by itself passes no `invoke`: a model's next step reads what it changed.
        self.refresh_joins();
        if let Ok((value, _)) = &result {
            // Engine apply's result identifies the actual output kind. An identically named
            // layer must never substitute for a produced standalone table (or vice versa).
            let layer = value
                .get("layer")
                .or_else(|| value.get("layers").and_then(|v| v.get(0)))
                .and_then(Value::as_u64)
                .and_then(|id| u32::try_from(id).ok())
                .and_then(|id| self.map().layer(id))
                .map(|l| OutputRef::ExistingLayer(LayerKey::of(self.map(), l)));
            let table = value
                .get("table")
                .or_else(|| value.get("tables").and_then(|v| v.get(0)))
                .and_then(Value::as_str)
                .and_then(|name| self.project.tables.iter().find(|t| t.dataset.name == name))
                .map(|t| OutputRef::ExistingTable(t.id));
            if let (Some(cursor), Some(out)) = (&mut self.policy.cursor, layer.or(table)) {
                cursor.outputs.insert(number, out);
            }
        }
        result
    }
    /// Native raster starters admit the command before reading any inputs or preparing work.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn start_raster(&mut self, command: &str, params: &Value) -> Result<crate::cmd::workflows::RasterRun, String> {
        let op = self.authorize(command, params)?;
        let CommandOp::Registered { spec, params } = op.op else { return Err("not a registered raster command".into()) };
        let named = self.layer_id(&params).ok();
        let active = self.active_layer;
        if named.is_some() {
            self.active_layer = named;
        }
        let enabled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (spec.enabled)(self))).unwrap_or(Some("unavailable"));
        self.active_layer = active;
        if let Some(why) = enabled {
            return Err(self.condition_error(&spec, &params, why));
        }
        if let Some(error) = self.streamed_edit(spec.id, spec.mutates, spec.label, named.or(active)) {
            return Err(error);
        }
        let node = op.node;
        let source = Some(spec.id);
        let op = Authorized { op: RasterOp { spec, params }, node: node.clone() };
        // Prepared outside a command: what it couldn't read as true or false is said here (#1600).
        self.with_unread_bools(source, |s| s.with_node(node, |s| crate::cmd::workflows::raster_start_raw(s, op)))
    }
    /// A UI completion resumes the stored owner; scoped callers must already be that owner.
    pub fn finish_raster(&mut self, command: &str, id: u64, params: &Value) -> CmdResult {
        let c = self
            .work
            .raster_results
            .iter()
            .find(|(n, _)| *n == id)
            .and_then(|(_, m)| m.continuation.clone())
            .ok_or("no pending raster with that id")?;
        if !self.policy.scopes.is_empty() {
            self.continuation_owner(&c)?;
        }
        // A run whose extension was turned off while it ran is never finished: its raster is
        // let go here rather than kept to no end.
        if let Some(why) = self.extensions().blocks(c.node.id()) {
            self.work.raster_results.retain(|(n, _)| *n != id);
            return Err(why);
        }
        let mut params = params.clone();
        params.as_object_mut().ok_or("raster completion parameters must be an object")?.insert("ran".into(), json!(id));
        self.resume(&c, |s| s.run(command, &params))?
    }
    /// Builds a raw model token only inside its admitted model.run node.
    pub(crate) fn authorize_model(&mut self, p: &Value) -> Result<Authorized<ModelOp>, String> {
        let (name, graph, _) = crate::cmd::workflows::model_graph(self, p)?;
        let node = self.policy.nodes.last().cloned().ok_or("a model must run through model.run")?;
        Ok(Authorized { op: ModelOp { name, graph }, node })
    }
    /// The sole Handler call seam; preserves transaction ownership and provenance rollback.
    pub(crate) fn invoke(&mut self, op: Authorized<CommandOp>, txn: Txn) -> CmdResult {
        #[cfg(not(target_arch = "wasm32"))]
        if self.depth == 0 && self.on_journal.is_some() {
            self.journal_command_caller = Some(self.journal_caller(op.node.id()));
        }
        // Joined columns (#4161) are worked out around every command, whatever runs it (`run`,
        // a script's, task's or plugin's step, a background read landing), and none may write one.
        self.refresh_joins_and(self.depth == 0);
        if let CommandOp::Registered { spec, params } = &op.op {
            crate::cmd::join::refuse_write(self, spec.id, params)?;
        }
        // Where the layers of an add land is the command's own, a script's or a task's line too:
        // each starts afresh, and the command it is a part of gets its own back. One run by itself
        // is part of none, whatever a panic left.
        let outer_landing = self.landing.replace(crate::cmd::navigate::Landing::default()).filter(|_| self.depth > 0);
        let result = self.invoke_unfloored(op, txn);
        self.landing = outer_landing;
        self.refresh_joins_and(self.depth == 0);
        // Whatever the command replaced, new features stay above the ids field packages hold: here,
        // where every command runs (a script's or a task's lines too), so the next one allocates
        // above them.
        self.keep_field_floors();
        #[cfg(not(target_arch = "wasm32"))]
        self.sync_live_postgis();
        result
    }
    /// [`Self::invoke`], before field packages' id floors are kept.
    fn invoke_unfloored(&mut self, op: Authorized<CommandOp>, txn: Txn) -> CmdResult {
        let node = op.node.clone();
        match &op.op {
            CommandOp::Plugin { pin, .. } => {
                // A plugin's command is a transaction of its own, never a step of another
                // command: scripts and tasks run registered commands only, and a plugin can't run
                // another's.
                if !matches!(txn, Txn::Own) {
                    return Err("a plugin's command runs only by itself, not as a step of another command".into());
                }
                let pin = pin.clone();
                // Plugin host calls are checked against the pinned manifest, not an invented
                // finite list of calls made by code that has yet to run.
                let cursor = self.policy.cursor.take();
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.with_node(node, |s| s.narrowed(Narrow::Plugin(pin), |s| s.run_plugin(op))?)
                }));
                self.policy.cursor = cursor;
                match r {
                    Ok(r) => r,
                    Err(p) => std::panic::resume_unwind(p),
                }
            }
            CommandOp::Registered { spec, params } => {
                let (spec, params) = (*spec, params.clone());
                if let Some(error) = self.url_completion_refusal(spec.id, &params)? {
                    return Err(error);
                }
                // The outer replay's mutation is part of its original admission, just like
                // the inner commands. Read this metadata before the handler consumes it.
                #[cfg(not(target_arch = "wasm32"))]
                let selection_epoch = crate::cmd::reads::peek::<crate::cmd::gp::RanAheads>(self, spec.id)
                    .and_then(|ran| ran.selection_admission.as_ref().map(|a| a.0));
                #[cfg(target_arch = "wasm32")]
                let selection_epoch = None;
                let mut node = node;
                let run = |s: &mut Session| {
                    if let Err(e) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.open_first(&spec, &params, &mut node)))
                        .unwrap_or_else(|payload| {
                            let incident = rustgis_data::incident::caught(payload.as_ref());
                            Err(rustgis_data::incident::message(spec.label, spec.mutates, &incident.id))
                        })
                    {
                        return Err(crate::durable::generated_text(&e));
                    }
                    s.with_node(node, |s| {
                        let editor = s.trust_editor(spec.id, &params);
                        let add = |s: &mut Session| {
                            let before = crate::service_logins::before(s, spec.id, &params)?;
                            let joined = spec.mutates.then(|| crate::cmd::join::hold(s));
                            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| spec.run.call(s, &params)))
                                .unwrap_or_else(|payload| {
                                    let incident = rustgis_data::incident::caught(payload.as_ref());
                                    Err(rustgis_data::incident::message(spec.label, spec.mutates, &incident.id))
                                });
                            // Refused here, inside the transaction, so what it did is undone.
                            let result = result.and_then(|value| {
                                joined.as_deref().map_or(Ok(()), |held| crate::cmd::join::check(s, held)).map(|()| value)
                            });
                            // A nested plugin command may fail after making additions. Its outer
                            // transaction owns rollback; mark those additions anonymous meanwhile.
                            if let Some(before) = before {
                                crate::service_logins::tag(s, &params, before, result.as_ref().unwrap_or(&Value::Null))?;
                            }
                            result
                        };
                        // An add command asked to read anonymously runs as an anonymous scope
                        // does, so what it adds is marked so too and never adopts a login.
                        let anonymous = s.web_logins.is_anonymous()
                            || (crate::service_logins::ADD_COMMANDS.contains(&spec.id) && crate::cmd::asks_anonymous(&params));
                        let result = crate::service_logins::anonymously(s, anonymous, add)
                            .unwrap_or_else(|payload| {
                                let incident = rustgis_data::incident::caught(payload.as_ref());
                                Err(rustgis_data::incident::message(spec.label, spec.mutates, &incident.id))
                            })
                            .map_err(|e| crate::durable::generated_text(&e));
                        if let Ok(value) = &result {
                            s.trust_after(spec.id, &params, value, editor);
                            #[cfg(not(target_arch = "wasm32"))]
                            if s.journal_replay.is_some() && spec.mutates && rustgis_data::progress::check().is_err() {
                                return Err("you cancelled".into());
                            }
                            #[cfg(not(target_arch = "wasm32"))]
                            if s.depth == 1
                                && spec.mutates
                                && s.journal_replay.as_ref().is_some_and(|expected| expected.shape != crate::journal::Shape::of(&s.project))
                            {
                                return Err("it gave a different result this time".into());
                            }
                            #[cfg(not(target_arch = "wasm32"))]
                            if s.depth == 1
                                && let Some(inputs) = s.journal_replay.as_ref().and_then(|check| check.inputs.as_ref())
                                && rustgis_data::provenance::current() != *inputs
                            {
                                return Err("it read different data this time".into());
                            }
                        }
                        result
                    })
                };
                // Each step that adds data, however it lands (a read ahead, a download, a URL
                // read in place, a line of a script or task), may add the layer the project takes
                // its system from, and any step that changes the project may find a raster added
                // earlier whose pixels have landed: taken then, so the steps after it (a new map)
                // start in it, and inside the transaction that made it, so Undo and a failure take
                // it back and the project is unsaved ([`crate::cmd::project::first_layer_watch`]).
                let first_layer = crate::cmd::project::first_layer_watch(self, &spec);
                // A command that doesn't mutate leaves the layers alone, unless it says it moves the
                // history (Undo, Redo) or replaces the project: what it did on the way (a nested
                // edit, an unsaved mark, a failure) doesn't excuse it, since by itself nothing
                // undoes it. Checked on every registered command the unit and integration tests
                // run, by itself or as a step, so one declared wrong fails them on the paths they
                // reach (AGENTS.md).
                #[cfg(any(test, feature = "declaration-check"))]
                let declared = (!spec.mutates
                    && !spec.effects.contains(crate::policy::Effect::History)
                    && !spec.effects.contains(crate::policy::Effect::Replaces))
                .then(|| self.restored().layers);
                let result = match txn {
                    Txn::Own => self.guarded(spec.label, spec.mutates, run),
                    Txn::Shared => self.shared_step(&spec, run),
                };
                if let (Ok(_), Some(before)) = (&result, first_layer) {
                    crate::cmd::project::take_first_layer_system(self, &before);
                }
                #[cfg(any(test, feature = "declaration-check"))]
                if let Some(before) = declared
                    && self.restored().layers != before
                {
                    self.declaration_broken.get_or_insert_with(|| format!("{} doesn't mutate but changed the layers. Keep layers unchanged in a .view() command, or remove .view() so the change gets an Undo step", spec.id));
                }
                self.url_completion_landed(spec.id, &params, &result);
                if result.is_ok() && (spec.mutates || spec.effects.contains(crate::policy::Effect::History)) && spec.id != "data.similar" {
                    // Edits and history moves can replace selections without select::set. History
                    // commands are non-mutating to avoid an extra Undo snapshot, but still express
                    // later selection intent. Pending reads must preserve it, on any layer.
                    // Similar's own result is derived output, not a new external selection intent.
                    let epoch = selection_epoch.unwrap_or_else(|| self.selection_epoch());
                    self.selection_intent = self.selection_intent.max(epoch);
                }
                result
            }
        }
    }
    /// Invalidates off-thread predicates whenever the active project generation changes.
    pub(crate) fn sync_policy_generation(&self) {
        self.policy.epoch.store(self.opened, std::sync::atomic::Ordering::SeqCst);
    }
    /// Carries the complete admitted predicate, including enclosing scopes and reach marks,
    /// into the opens off the frame of the project this command is about to install (its assigned
    /// point clouds and its saved database layers).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn replacement_still(&self) -> rustgis_data::source::remote::Still {
        use rustgis_data::source::remote;

        let mut still = super::scope::replacement_still(
            super::scope::ReplacementEpoch {
                epoch: self.policy.epoch.clone(),
                previous: self.opened,
                replacement: self.opened.wrapping_add(1),
                nodes: self.policy.nodes.clone(),
            },
            remote::current_still().unwrap_or_else(|| Arc::new(|| true)),
        );
        if remote::requests_held() {
            still = remote::held_still(still);
        }
        if remote::requests_unsigned() {
            still = remote::unsigned_still(still);
        }
        still
    }
    /// Copies the admitted tool authority without consulting its public name again.
    pub(crate) fn tool_continuation(&self, op: &Authorized<ToolOp>) -> Result<Continuation, String> {
        Ok(Continuation { credits: op.op.credits.clone(), ..self.continuation_for(op.node.clone())? })
    }
    /// The credits of what a vector tool makes of the layers `node` reads (#5081): theirs, as the map
    /// shows them now, each once. None for another tool.
    fn inputs_credits(&self, node: &Node, params: &Value) -> Vec<String> {
        let passes = |pin: &ToolPin| rustgis_analysis::passes_credits(pin.spec()) && rustgis_analysis::reads_layers(pin.spec().id, params);
        if !matches!(&node.op, Op::Tool(pin) if passes(pin)) {
            return Vec::new();
        }
        let layer = |target: &Target| match target {
            Target::Layer { key, .. } => key.get(self),
            Target::LayerInMap { map, id, instance, .. } => LayerKey { map: *map, id: *id, instance: *instance }.get(self),
            _ => None,
        };
        rustgis_map::distinct_credits(node.targets.iter().filter_map(layer).flat_map(rustgis_map::Layer::credits_shown))
    }
    /// Own private identity snapshots cross workers; display copies never become authority.
    fn continuation_for(&self, node: Arc<Node>) -> Result<Continuation, String> {
        let reads = node.effects.iter().any(|e| matches!(e, super::Effect::Files | super::Effect::Network | super::Effect::Plugin));
        let mut sources = Vec::new();
        let mut tables = Vec::new();
        if reads {
            for target in &node.targets {
                match target {
                    Target::Layer { key, .. } => {
                        if let Some(layer) = key.get(self) {
                            sources.push((*key, super::plan::private_source(layer)));
                        }
                    }
                    Target::Table { id, .. } => {
                        if let Some(t) = self.project.tables.iter().find(|t| t.id == *id) {
                            tables.push((*id, json!(t.dataset.source)));
                        }
                    }
                    Target::LayerInMap { map, id, .. } => {
                        if let Some(layer) = self.project.maps.iter().find(|m| m.instance_id() == *map).and_then(|m| m.layer(*id)) {
                            sources
                                .push((LayerKey { map: *map, id: *id, instance: layer.instance_id() }, super::plan::private_source(layer)));
                        }
                    }
                    Target::Default { .. } => {
                        for id in self.selected_layers().into_iter().chain(self.active_layer) {
                            if let Some(layer) = self.map().layer(id) {
                                sources.push((LayerKey::of(self.map(), layer), super::plan::private_source(layer)));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(Continuation {
            scope: self.scope(),
            node: node.clone(),
            opened: self.opened,
            map: self.map().instance_id(),
            epoch: self.policy.epoch.clone(),
            accounts: if reads { self.continuation_accounts(&node) } else { Value::Null },
            sources,
            time_sources: node_time_sources(&node),
            tables,
            credits: Vec::new(),
            s3: reads.then(|| crate::render::rustgis_tiles::s3::account_identity().map(|identity| vec![identity])).transpose()?,
        })
    }
    /// Native UI delivery re-enters the engine-held owner; a JSON completion cannot select it.
    pub fn finish_gp(&mut self, id: u64) -> CmdResult {
        let r = self.pending.iter().find(|r| r.id == id).ok_or("no finished run with that id")?;
        let (c, landing) = (r.continuation.clone(), crate::cmd::gp::landing(&r.result));
        self.check_gp_delivery(&c)?;
        if c.native_tool_owner() && self.policy.scopes.is_empty() {
            // Root is already the same native User, including for failure-only delivery.
            return self.resume_gp(&c, landing, |s| s.run_detailed("gp.finish", &json!({"id":id})).map_err(String::from))?;
        }
        self.resume(&c, |s| s.run_detailed("gp.finish", &json!({"id":id})).map_err(String::from))?
    }
    /// Names the tool whose run `gp.finish` lands, and the layer that run was started on, for its
    /// failure, as [`Self::with_node`] names `gp.run`'s; it reaches what the tool declared. Only
    /// when `gp.finish` is the command run, not a step of a script.
    pub(crate) fn name_landing(&mut self, c: &Continuation, tool: &str) {
        if self.depth > 1 {
            return;
        }
        self.attempt.tool = Some(tool.into());
        if matches!(c.node.op, Op::Tool(_)) {
            self.attempt.layer = c.node.only_layer();
            self.attempt.reach = self.attempt.reach.union(c.node.effects);
        }
    }
    /// Applies delivery status under the stored owner, after a live/generation check.
    pub fn acknowledge_gp_file(&mut self, id: u64, error: Option<&str>) -> CmdResult {
        let c = self.file_outputs.iter().find(|r| r.id == id).ok_or("no pending file with that id")?.continuation.clone();
        self.check_export_delivery(&c)?;
        self.resume_checked(&c, |s| s.run("gp.fileDelivered", &json!({"id":id,"error":error})))?
    }
    /// Retries the same pinned plugin command and exact parameters under its initiating scope.
    pub(crate) fn retry_continuation(&mut self, c: &Continuation, params: &Value) -> CmdResult {
        self.command_epilogue(c.node.id(), params, |s| {
            s.check_continuation(c)?;
            if &c.node.params != params {
                return Err("the retry's parameters changed".into());
            }
            let Op::Plugin(cmd, pin) = &c.node.op else { return Err("not a plugin continuation".into()) };
            let op =
                Authorized { op: CommandOp::Plugin { cmd: cmd.clone(), pin: pin.clone(), params: params.clone() }, node: c.node.clone() };
            s.resume(c, |s| s.run_plugin(op))?
        })
    }
    /// Whether the executing command was admitted with a file effect. A raster job captures
    /// this before leaving the command so a later memory decision cannot add that effect.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn admitted_file_effect(&self, command: &str) -> bool {
        self.policy.nodes.last().is_some_and(|node| node.id() == command && node.effects.contains(super::Effect::Files))
    }

    /// Applies the engine decision to non-command plugin host capabilities.
    pub(crate) fn host_effect(&self, effects: super::Effects, what: &'static str) -> Result<(), String> {
        let node = Node {
            context: self.map().instance_id(),
            line: None,
            op: Op::Adapter(what),
            params: Value::Null,
            effects,
            targets: Vec::new(),
            places: Vec::new(),
            file_places: None,
            file_given: None,
            file_read: None,
            file_written: false,
            unlisted: crate::cmd::Unlisted::Unknown,
            display: Default::default(),
            children: Vec::new(),
            item: None,
            generated: false,
            number: 0,
            wires: Vec::new(),
            graph_output: false,
            fixed_tool: None,
            auth: None,
            open_guard: Default::default(),
        };
        if node.decision(self, &self.scope())? != Decision::Allow {
            return Err("this host request needs approval".into());
        }
        Ok(())
    }
    /// Layer bindings recorded for the currently executing `raster.functionChain` or
    /// `raster.function` node when running under an approved plan (`policy.cursor`):
    /// `Some((bound_ids, made_names))` for the active map, or `None` for direct / unbound calls.
    pub(crate) fn bound_chain_targets(&self) -> Option<(Vec<(u32, u64)>, Vec<String>)> {
        self.policy.cursor.as_ref()?;
        let node = self.policy.nodes.last().filter(|n| matches!(n.id(), "raster.functionChain" | "raster.function"))?;
        let map = self.map().instance_id();
        let mut ids = Vec::new();
        let mut made = Vec::new();
        for target in &node.targets {
            match target {
                Target::LayerInMap { map: m, id, instance, .. } if *m == map => ids.push((*id, *instance)),
                Target::Layer { key, .. } if key.map == map => ids.push((key.id, key.instance)),
                Target::MadeLayer { map: m, name } if *m == map => made.push(name.clone()),
                _ => {}
            }
        }
        Some((ids, made))
    }
    /// Layer and table targets bound on the currently executing `gp.run` tool node, so a deferred
    /// GeoLibre run can refuse inputs created during the same plugin command before staging.
    /// Returns `None` if the expected `gp.run` tool child is missing so callers fail closed.
    ///
    /// What the command made is a `Layer` or `Table` here, as each of a plugin's calls is bound once
    /// those before it ran. Names of what is still to be made (`Target::MadeDataset` and the like)
    /// come only in a plan of several steps, a script's or a model's, which plugins can't run.
    pub(crate) fn current_tool_targets(&self) -> Option<(Vec<(u64, u32, u64)>, Vec<u32>)> {
        let node = self.policy.nodes.last().and_then(|n| n.children.first())?;
        let mut layers = Vec::new();
        let mut tables = Vec::new();
        for target in &node.targets {
            match target {
                Target::Layer { key, .. } => layers.push((key.map, key.id, key.instance)),
                Target::LayerInMap { map, id, instance, .. } => layers.push((*map, *id, *instance)),
                Target::Table { id, .. } => tables.push(*id),
                Target::Default { .. } => {
                    for id in self.selected_layers().into_iter().chain(self.active_layer) {
                        if let Some(layer) = self.map().layer(id) {
                            layers.push((self.map().instance_id(), layer.id, layer.instance_id()));
                        }
                    }
                }
                _ => {}
            }
        }
        Some((layers, tables))
    }
    /// Captures restricted authority only while an admitted operation is executing.
    pub(crate) fn continuation(&self) -> Result<Continuation, String> {
        let node = self.policy.nodes.last().cloned().ok_or("late work needs an authorized initiating operation")?;
        self.continuation_for(node)
    }
    /// Runs an export's or a read's `opens` step (opening a saved login) after admission and before
    /// `with_node` installs the execution continuation and request predicate. Only if `opens`
    /// actually changed this session's web-login identity is the node's web runtime snapshot
    /// refreshed (preserving non-web admission snapshots).
    fn open_first(&mut self, spec: &crate::CommandSpec, params: &Value, node: &mut Arc<Node>) -> Result<(), String> {
        use crate::{OffTheWindow, cmd::reads::ReadSpec};
        let (OffTheWindow::Export { opens: Some(opens), .. } | OffTheWindow::Read(ReadSpec { opens: Some(opens), .. })) =
            spec.off_the_window
        else {
            return Ok(());
        };
        self.continuation_for(node.clone())?.check()?;
        let before = crate::render::rustgis_tiles::logins::account_identity(self.web_logins.session_id())?;
        opens(self, params)?;
        let after = crate::render::rustgis_tiles::logins::account_identity(self.web_logins.session_id())?;
        if after != before {
            let mut updated = (**node).clone();
            if let Some(auth) = &updated.auth {
                updated.auth = Some(Arc::new(auth.with_current_web(self)?));
            }
            *node = Arc::new(updated);
        }
        Ok(())
    }
    /// Retains the admitted token-generation authority without its password. Canonicalizing the
    /// already-resolved connection selector keeps name-based calls bound to the same login identity.
    pub(crate) fn token_continuation(&self, id: &str) -> Result<Continuation, String> {
        let node = self.policy.nodes.last().ok_or("late work needs an authorized initiating operation")?;
        let mut clean = (**node).clone();
        if let Some(params) = clean.params.as_object_mut() {
            params.remove("password");
            params.insert("id".into(), json!(id));
        }
        self.continuation_for(Arc::new(clean))
    }
    /// Checks generation, map, revocation, current load and private source/account identity.
    pub(crate) fn check_continuation(&self, c: &Continuation) -> Result<(), String> {
        self.check_continuation_origin(c)?;
        if c.map != self.map().instance_id() {
            return Err("this run belongs to a replaced project or another map".into());
        }
        Ok(())
    }
    /// Checks live authority and the original identities without routing into the currently displayed map.
    pub(crate) fn check_continuation_origin(&self, c: &Continuation) -> Result<(), String> {
        self.check_continuation_accounts(c)?;
        if c.sources.iter().any(|(key, source)| key.get(self).is_none_or(|l| super::plan::private_source(l) != *source)) {
            return Err("the live source or account changed since this request started".into());
        }
        if c.time_sources.as_ref().is_some_and(|old| {
            *old != crate::cmd::time::following_sources(self).into_iter().map(|(m, l, s)| (m, l, s.to_string())).collect::<Vec<_>>()
        }) {
            return Err("the live map or time source changed since this request started".into());
        }
        if c.tables
            .iter()
            .any(|(id, source)| self.project.tables.iter().find(|t| t.id == *id).is_none_or(|t| json!(t.dataset.source) != *source))
        {
            return Err("the live table source changed since this request started".into());
        }
        Ok(())
    }
    /// Lifetime, load and exact active accounts apply even to failure-only owned tool delivery.
    pub(crate) fn check_continuation_accounts(&self, c: &Continuation) -> Result<(), String> {
        c.check()?;
        if c.opened != self.opened {
            return Err("this run belongs to a replaced project".into());
        }
        if !c.accounts.is_null() && c.accounts != self.continuation_accounts(&c.node) {
            return Err("the live source or account changed since this request started".into());
        }
        Ok(())
    }
    /// GP owns its input snapshot. Native delivery still checks lifetime, loads and accounts;
    /// the GP owner fits its result to the original map and source before application.
    pub(crate) fn check_gp_delivery(&self, c: &Continuation) -> Result<(), String> {
        if !self.policy.scopes.is_empty() && !self.scope().same_caller(&c.scope) {
            return Err("this run belongs to another caller".into());
        }
        if c.native_tool_owner() { self.check_continuation_accounts(c) } else { self.check_continuation(c) }
    }
    /// Rebinds only native owned inputs after the GP owner has checked actual source identity.
    /// Missing inputs are valid for a new output from the owned snapshot; updates are fitted by GP.
    pub(crate) fn refit_gp_sources(
        &self,
        c: &mut Continuation,
        read: &std::collections::HashMap<String, crate::cmd::gp::Read>,
    ) -> Result<(), String> {
        if !c.native_tool_owner() {
            return self.check_continuation(c);
        }
        let mut sources = Vec::new();
        for (key, old) in &c.sources {
            if let Some(layer) = key.get(self) {
                let now = super::plan::private_source(layer);
                if now != *old && !read.values().any(|r| r.materialized(key.id, key.instance, layer)) {
                    return Err("the live source or account changed since this request started".into());
                }
                sources.push((*key, now));
            }
        }
        let mut tables = Vec::new();
        for (id, old) in &c.tables {
            if let Some(table) = self.project.tables.iter().find(|t| t.id == *id) {
                if json!(table.dataset.source) != *old {
                    return Err("the live table source changed since this request started".into());
                }
                tables.push((*id, old.clone()));
            }
        }
        c.sources = sources;
        c.tables = tables;
        Ok(())
    }
    /// The native GP owner distinguishes map edits, project-wide outputs and failure-only delivery.
    /// Its sealed result chooses the route; source/account/lifetime checks remain at the applicable boundary.
    pub(crate) fn check_gp_finish(&self, c: &Continuation, landing: crate::cmd::gp::Landing) -> Result<(), String> {
        if !self.scope().same_caller(&c.scope) {
            return Err("this run belongs to another caller".into());
        }
        if c.native_tool_owner() {
            match landing {
                crate::cmd::gp::Landing::Failure => self.check_continuation_accounts(c),
                crate::cmd::gp::Landing::Project => self.check_continuation_origin(c),
                crate::cmd::gp::Landing::Map => self.check_continuation(c),
            }
        } else {
            self.check_continuation(c)
        }
    }
    /// Re-enters an owned GP completion, retaining actor and panic-safe scope restoration.
    pub(crate) fn resume_gp<T>(
        &mut self,
        c: &Continuation,
        landing: crate::cmd::gp::Landing,
        f: impl FnOnce(&mut Session) -> T,
    ) -> Result<T, String> {
        self.check_gp_finish(c, landing)?;
        self.resume_checked(c, f)
    }
    /// Refuses another caller without consuming the rightful owner's result.
    pub(crate) fn continuation_owner(&self, c: &Continuation) -> Result<(), String> {
        if !self.scope().same_caller(&c.scope) {
            return Err("this run belongs to another caller".into());
        }
        self.check_continuation(c)
    }
    /// Refuses foreign ingress before a failed start may retire its owner's queued work.
    pub(crate) fn check_delivery_owner(&self, c: &Continuation) -> Result<(), String> {
        if !self.policy.scopes.is_empty() && !self.scope().same_caller(&c.scope) {
            return Err("this run belongs to another caller".into());
        }
        Ok(())
    }
    /// Exactly the caller that started the late work, root and scoped alike: another caller (even
    /// the trusted native root, which `check_delivery_owner` lets deliver) is refused before it
    /// can read, consume or cancel the owner's result.
    pub(crate) fn same_owner(&self, c: &Continuation) -> Result<(), String> {
        if !self.scope().same_caller(&c.scope) {
            return Err("this run belongs to another caller".into());
        }
        Ok(())
    }
    /// Native workers may deliver at root; an existing ingress must own the stored continuation.
    pub(crate) fn check_delivery(&self, c: &Continuation) -> Result<(), String> {
        self.check_delivery_owner(c)?;
        self.check_continuation(c)
    }
    /// Re-enters stored authority synchronously and restores stacks even on panic.
    pub(crate) fn resume<T>(&mut self, c: &Continuation, f: impl FnOnce(&mut Session) -> T) -> Result<T, String> {
        self.check_continuation(c)?;
        self.resume_checked(c, f)
    }
    /// Restores the stored principal and actor after the owner-specific admission has succeeded.
    fn resume_checked<T>(&mut self, c: &Continuation, f: impl FnOnce(&mut Session) -> T) -> Result<T, String> {
        let n = self.policy.nodes.len();
        self.policy.nodes.push(c.node.clone());
        let owned = c.clone();
        let still = Arc::new(move || owned.check().is_ok()) as crate::render::rustgis_tiles::cache::Still;
        // What its admission let through is checked again as it is opened or written, as when it
        // started (`with_node`, #4005).
        let guard = c.node.open_guard.0.clone();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            rustgis_data::open_guard::with_guard(guard, || {
                crate::render::rustgis_tiles::cache::with_still(still, || self.in_scope(c.scope.clone(), f))
            })
        }));
        self.policy.nodes.truncate(n);
        match r {
            Ok(r) => r,
            Err(p) => std::panic::resume_unwind(p),
        }
    }
}

/// Retains exactly the time-following set chosen at initiation, including secondary maps.
fn node_time_sources(n: &Node) -> Option<Vec<(u64, u32, String)>> {
    n.targets.iter().find_map(|t| match t {
        Target::TimeSources(s) => Some(s.clone()),
        _ => None,
    })
}
