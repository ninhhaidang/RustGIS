//! What a failed command is known to have left, worked out where commands run rather than said by
//! each of them.

use rustgis_data::cmd_error::{CmdError, Failed, Outcome};
use rustgis_data::subject::Subject;
use rustgis_map::Camera;
use serde_json::Value;

use crate::policy::{Effects, LayerKey};
use crate::{CmdResult, CommandSpec, Restored, RunResult, Session};

/// What the outermost command running now has done so far, for the error if it fails.
#[derive(Default)]
pub(crate) struct Attempt {
    /// It got past its checks, so something may have been done.
    pub(crate) began: bool,
    /// What it and the commands and tools it ran declare they reach.
    pub(crate) reach: Effects,
    /// It failed and the project was restored.
    pub(crate) rolled_back: bool,
    /// Work beside the command touched the project, where [`Standing`] can't tell.
    pub(crate) disturbed: bool,
    /// The one layer it was run on.
    pub(crate) layer: Option<LayerKey>,
    /// The tool it ran, by name: `gp.run`'s, or the one whose run `gp.finish` lands.
    pub(crate) tool: Option<String>,
}

/// What a command that left the project alone leaves as it was: compared, since some work around a
/// command is outside its rollback (a style's view taken before it, a save or an Undo in a script).
#[derive(PartialEq)]
struct Standing {
    project: Restored,
    saved: Option<u64>,
    undo: usize,
    redo: usize,
    active_map: u64,
    active_layout: Option<usize>,
    active_layer: Option<u32>,
    cameras: Vec<(u64, Camera)>,
    selections: Option<u64>,
}

/// The name of the file a command's `params` give it: its `path`'s, or the `fileName` of data given
/// as bytes or text, read as its importer reads it.
pub fn given_file(params: &Value) -> Option<String> {
    let text = |key: &str| params.get(key).and_then(Value::as_str);
    let named = || {
        text("fileName")
            .filter(|raw| !rustgis_data::diagnostics::path_holds_secret(raw))
            .and_then(crate::cmd::raster::bytes_file_name)
            .map(str::to_string)
    };
    text("path").and_then(Failed::file_of).or_else(named)
}

/// The initiating map and layer of a background operation.
#[derive(Clone, Copy)]
pub struct StartedOn {
    opened: u64,
    map: u64,
    layer: Option<LayerKey>,
}

impl StartedOn {
    pub(crate) fn new(opened: u64, map: u64, layer: Option<LayerKey>) -> Self {
        Self { opened, map: layer.map_or(map, |key| key.map), layer }
    }
}

/// Observes a background start only until admission and preparation return.
#[cfg(not(target_arch = "wasm32"))]
#[must_use]
pub struct BackgroundStart {
    before: Standing,
    notice: u64,
    command: &'static str,
    on: StartedOn,
}

/// Whether `layer` in the parameters of `spec` is its own, not a key it ignores.
pub(crate) fn reads_layer(spec: &CommandSpec) -> bool {
    // One that reads a file's or service's dataset by `layer` names none of the project's.
    !crate::cmd::layer::external_dataset_selector(spec.id) && spec.param_keys().is_none_or(|keys| keys.contains(&"layer"))
}

/// Whether `spec`, reaching `reach` with what it ran, changes the project only where [`Standing`]
/// sees it: it takes no edit transaction and reaches only files, services and the project's
/// replacement (an export, a save, an open). View-only commands without external effects keep
/// `Outcome::NotStated` once they begin running; file-, network- or replacement-reaching ones
/// report `Outcome::ProjectUnchanged` only when [`Standing`] (including cameras, active layout or
/// layer, and selections) matches before and after.
fn only_reads_and_writes_out(spec: &CommandSpec, reach: Effects) -> bool {
    use crate::policy::Effect;
    let outside = Effects::NONE.with(Effect::Files).with(Effect::Network).with(Effect::Replaces);
    !spec.mutates && reach.union(outside) == outside && reach.reaches_outside_project()
}

impl Session {
    fn selections_hash(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.project.maps.len().hash(&mut h);
        for map in &self.project.maps {
            map.instance_id().hash(&mut h);
            map.layers.len().hash(&mut h);
            for layer in &map.layers {
                layer.id.hash(&mut h);
                layer.selection.hash(&mut h);
            }
        }
        self.project.tables.len().hash(&mut h);
        for table in &self.project.tables {
            table.id.hash(&mut h);
            table.selection.hash(&mut h);
        }
        h.finish()
    }

    fn standing(&self, track_selections: bool) -> Standing {
        Standing {
            project: self.restored(),
            saved: self.saved,
            undo: self.undo.len(),
            redo: self.redo.len(),
            active_map: self.map().instance_id(),
            active_layout: self.active_layout,
            active_layer: self.active_layer,
            cameras: self.project.maps.iter().map(|map| (map.instance_id(), map.camera)).collect(),
            selections: track_selections.then(|| self.selections_hash()),
        }
    }

    /// Runs a command as [`Session::run`] does, and says with its error what is known of the
    /// failure: the code, the layer it was run on and what it left.
    pub fn run_detailed(&mut self, id: &str, params: &Value) -> RunResult {
        self.run_attempt(id, params, |s| s.run(id, params))
    }

    /// Lands, with `f`, work the window started in the background for `asked`, the command its
    /// user asked for: a read, a download or an in-place open whose last step `id` runs now
    /// ([`Session::run_detailed`]'s account of what a failure left). Its error notice says
    /// `asked`, not that step, and keeps `file`, the file it was to add, for a heading while
    /// there is no layer to name, and `layer`, the layer (its live identity) it was asked for,
    /// while that is still in the map in view and the step names none of its own.
    pub fn land_detailed(
        &mut self,
        id: &str,
        params: &Value,
        asked: &'static str,
        file: Option<String>,
        layer: Option<u64>,
        f: impl FnOnce(&mut Self) -> CmdResult,
    ) -> RunResult {
        self.run_attempt_as(id, params, Some((asked, file, layer)), f)
    }

    /// Runs `f`, a command or script with `params`, and adds to its error what is known of it. A
    /// step of another command keeps its text only: what it left is the outer command's to say.
    pub(crate) fn run_attempt(&mut self, id: &str, params: &Value, f: impl FnOnce(&mut Self) -> CmdResult) -> RunResult {
        self.run_attempt_as(id, params, None, f)
    }

    /// [`Session::run_attempt`], its failure said as `asked` (the command, what it was to add and
    /// the layer it was asked for) when given.
    fn run_attempt_as(
        &mut self,
        id: &str,
        params: &Value,
        asked: Option<(&'static str, Option<String>, Option<u64>)>,
        f: impl FnOnce(&mut Self) -> CmdResult,
    ) -> RunResult {
        if self.depth > 0 {
            return f(self).map_err(Into::into);
        }
        // Only hash selections for view commands whose declared effects qualify for the
        // `only_reads_and_writes_out` path, keeping mutating and in-project calls O(1) in selection size.
        // Work landing (`asked`) doesn't either, so landing costs the same whatever is selected.
        let track_selections = asked.is_none() && self.registry.get(id).is_some_and(|spec| only_reads_and_writes_out(spec, spec.effects));
        let before = self.standing(track_selections);
        // A style still loading is followed before the command, outside it: it may fetch.
        self.attempt = Attempt { disturbed: self.style_view.is_some(), ..Attempt::default() };
        let mark = self.notice_mark();
        let result = f(self);
        let attempt = std::mem::take(&mut self.attempt);
        let (command, given, landing_layer) = match asked {
            Some((command, file, layer)) => (Some(command), file, layer),
            None => (None, None, None),
        };
        let result = result.map_err(|message| {
            let spec = self.registry.get(id).copied();
            let reach = attempt.reach.union(spec.map_or(Effects::NONE, |spec| spec.effects));
            let only_out = spec.is_some_and(|spec| only_reads_and_writes_out(&spec, reach));
            let left_alone = !attempt.began || attempt.rolled_back || (only_out && before.selections.is_some());
            let known = left_alone && !attempt.disturbed && self.standing(before.selections.is_some()) == before;
            let outcome = match (known, reach.reaches_outside_project()) {
                (false, _) => Outcome::NotStated,
                (true, true) => Outcome::ProjectUnchanged,
                (true, false) => Outcome::Unchanged,
            };
            let layer = match attempt.layer {
                // Layer ids are a map's own, so one of another map can't be named by its id.
                Some(key) => (key.map == self.map().instance_id() && key.get(self).is_some()).then_some(key.id),
                // Work landing on the layer it was asked for, while that is in the map in view.
                None if landing_layer.is_some() => {
                    self.map().layers.iter().find(|layer| Some(layer.instance_id()) == landing_layer).map(|layer| layer.id)
                }
                // Refused before it ran: the layer it names, only for the native user scope so
                // policy refusals do not reveal whether a named layer exists.
                None => spec
                    .filter(|spec| {
                        !attempt.began && self.policy_user() && reads_layer(spec) && !params.get("layer").is_some_and(Value::is_array)
                    })
                    .and_then(|spec| self.named_condition_layer(&spec, params)),
            };
            CmdError::new(message, layer.map(|id| Subject::Layer { id }), outcome)
        });
        if let Err(error) = &result {
            // Work landing names what it was to add.
            let file = given.or_else(|| given_file(params));
            let tool = attempt
                .tool
                .or_else(|| {
                    let name = (id == "gp.run").then(|| params.get("tool").and_then(Value::as_str)).flatten()?;
                    crate::cmd::gp::resolve_tool(name).map(|spec| spec.name.to_string())
                })
                // A plugin's command, whose notices name only "Plugin", by its own label.
                .or_else(|| rustgis_plugins::command(id).map(|command| command.decl.label));
            self.keep_failed(mark, error, tool, file, command);
        }
        result
    }

    /// Where background work for the project opened as `opened` was asked: the map (its identity)
    /// then in view and the layer (its incarnation) it was asked on, for
    /// [`Session::keep_failure_as`]. A layer no longer in that map is left out.
    pub fn started_on(&self, opened: u64, map: u64, layer_instance: Option<u64>) -> StartedOn {
        let layer = layer_instance.and_then(|instance| {
            let in_map = self.project.maps.iter().find(|m| m.instance_id() == map)?;
            in_map.layers.iter().find(|l| l.instance_id() == instance).map(|l| LayerKey::of(in_map, l))
        });
        StartedOn::new(opened, map, layer)
    }

    /// Begins a dispatch that only admits or prepares background work. This costs the same
    /// regardless of how many features are selected.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn begin_background_start(&mut self, command: &'static str, params: &Value) -> BackgroundStart {
        let before = self.standing(false);
        let map = self.map();
        let layer = self
            .registry
            .get(command)
            .filter(|spec| self.policy_user() && reads_layer(spec) && !params.get("layer").is_some_and(Value::is_array))
            .and_then(|spec| self.named_condition_layer(spec, params))
            .and_then(|id| map.layer(id))
            .map(|layer| LayerKey::of(map, layer));
        let on = StartedOn::new(self.opened, before.active_map, layer);
        self.attempt = Attempt { disturbed: self.style_view.is_some(), ..Attempt::default() };
        BackgroundStart { before, notice: self.notice_mark(), command, on }
    }

    /// Reports a start refusal at a dispatch whose errors already go to the status bar.
    /// Only refusals known to precede work can use the comparison without selections.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn end_background_start(&mut self, mark: BackgroundStart, result: &CmdResult) {
        let attempt = std::mem::take(&mut self.attempt);
        if let Err(error) = result {
            let on = if let Some(key) = attempt.layer { StartedOn::new(mark.on.opened, key.map, Some(key)) } else { mark.on };
            if self.opened != on.opened {
                let text = Self::redacted(error);
                self.ensure_background_error_notice(mark.notice, mark.command, &text);
                return;
            }
            // Save can reach its preparer before finding it has no path. That check comes
            // before it takes the project snapshot or prepares a write.
            let missing_save_path = mark.command == "project.save"
                && rustgis_data::error::ErrorCode::from_message(error) == Some(rustgis_data::error::ErrorCode::ProjectPathRequired);
            let outcome = if (!attempt.began || missing_save_path) && !attempt.disturbed && self.standing(false) == mark.before {
                Outcome::Unchanged
            } else {
                Outcome::NotStated
            };
            self.keep_background_failure(mark.notice, mark.command, error, on, outcome);
        }
    }

    /// Keeps a background failure with the notice that reports it, creating the notice when the
    /// dispatch hasn't already reported it. A result from a closed project keeps its old notice.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn keep_background_failure(&mut self, mark: u64, command: &'static str, error: &str, on: StartedOn, outcome: Outcome) {
        self.keep_failure_as(mark, command, error, on, None, outcome);
    }

    /// Keeps what is known of a failure the window says as `command` with the notice since
    /// `mark` that says `error`, made if none does yet: work that failed before it could land (a
    /// read on its thread, a download), or a window command. `file` is the file `command` was asked
    /// to add, while no layer names it.
    pub fn keep_failure_as(
        &mut self,
        mark: u64,
        command: &'static str,
        error: &str,
        on: StartedOn,
        file: Option<String>,
        outcome: Outcome,
    ) {
        if self.opened != on.opened {
            return;
        }
        let text = Self::redacted(error);
        self.ensure_background_error_notice(mark, command, &text);
        let failed = Failed {
            outcome,
            subject: on.layer.map(|key| Subject::Layer { id: key.id }),
            map: Some(on.map),
            layer_instance: on.layer.map(|key| key.instance),
            tool: None,
            file: file.map(|file| Self::redacted(&file).into_string()),
            asked: Some(command),
        };
        self.attach_failed(mark, &text, failed, Some(command));
    }

    fn ensure_background_error_notice(&mut self, mark: u64, command: &'static str, text: &rustgis_data::diagnostics::Redacted) {
        if !self.notices_since(mark).iter().any(|notice| notice.error && notice.text == text.as_str()) {
            use rustgis_data::diagnostics::Severity;
            self.publish_notice(text.clone(), Severity::Error, Some(command), None, false, None);
        }
    }

    /// Keeps what is known of `error` with the notice its run said it in, since `mark`, and with
    /// that notice's history entry, so the front ends can say what it left and offer what fixes it.
    fn keep_failed(&mut self, mark: u64, error: &CmdError, tool: Option<String>, file: Option<String>, command: Option<&'static str>) {
        let text = Self::redacted(error.message());
        let subject = error.subject().cloned();
        let map = self.map().instance_id();
        let layer_instance = match &subject {
            Some(Subject::Layer { id } | Subject::Feature { layer: id, .. }) => self.map().layer(*id).map(|layer| layer.instance_id()),
            None => None,
        };
        // Work landing may fail in its own checks, before any command said it.
        if let Some(command) = command {
            self.ensure_background_error_notice(mark, command, &text);
        }
        let file = file.map(|file| Self::redacted(&file).into_string());
        let failed = Failed { outcome: error.outcome(), subject, map: Some(map), layer_instance, tool, file, asked: command };
        self.attach_failed(mark, &text, failed, command);
    }

    fn attach_failed(&mut self, mark: u64, text: &rustgis_data::diagnostics::Redacted, failed: Failed, command: Option<&'static str>) {
        let since = usize::try_from(self.notices_given.saturating_sub(mark)).unwrap_or(usize::MAX).min(self.notices.len());
        let start = self.notices.len() - since;
        let said = self.notices.iter_mut().skip(start).rev().find(|notice| notice.error && notice.text == text.as_str());
        if let Some(notice) = said {
            if let Some(command) = command {
                notice.command = Some(command.into());
            }
            if let Some(record) = notice.record {
                self.diagnostics.failed(record, failed.clone());
            }
            notice.failed = Some(failed);
        }
    }
}

#[cfg(test)]
mod tests {
    use rustgis_data::cmd_error::Outcome;
    use rustgis_data::error::ErrorCode;
    use rustgis_data::subject::Subject;
    use serde_json::{Value, json};

    use crate::policy::{AgentAccess, AssistantAccess, Call, Effects, Revocation, Scope};
    use crate::{Session, sample};

    struct Live;
    impl Revocation for Live {
        fn allows(&self, _: Effects) -> bool {
            true
        }
    }

    fn agent() -> Scope {
        Scope::agent(AgentAccess::Full, false, "test", None, std::sync::Arc::new(Live))
    }

    fn cities(s: &Session) -> Option<Subject> {
        s.map().layer_by_name("Cities").map(|layer| Subject::Layer { id: layer.id })
    }

    #[test]
    fn a_failed_edit_names_its_layer_and_says_nothing_changed() {
        let mut s = Session::new(sample::world_project());
        let failed = s.run_detailed("layer.rename", &json!({"layer": "Cities", "name": ""})).unwrap_err();
        assert_eq!((failed.outcome(), failed.subject().cloned()), (Outcome::Unchanged, cities(&s)));
        assert_eq!(failed.code(), Some(ErrorCode::MissingParameter));
        // Refused before it ran.
        let failed = s.run_detailed("layer.rename", &json!({"layer": "Nowhere", "name": "x"})).unwrap_err();
        assert_eq!((failed.outcome(), failed.subject(), failed.code()), (Outcome::Unchanged, None, Some(ErrorCode::LayerNotFound)));
        let failed = s.run_detailed("no.such", &Value::Null).unwrap_err();
        assert_eq!((failed.outcome(), failed.code()), (Outcome::Unchanged, Some(ErrorCode::UnknownCommand)));
    }

    #[test]
    fn the_notice_and_its_history_entry_keep_what_a_failure_left() {
        let mut s = Session::new(sample::world_project());
        let cities_instance = s.map().layer_by_name("Cities").map(|layer| layer.instance_id());
        let failed = s.run_detailed("layer.rename", &json!({"layer": "Cities", "name": ""})).unwrap_err();
        let notice = s.notices.iter().rev().find(|n| n.error).cloned().unwrap();
        let kept = notice.failed().cloned().unwrap();
        assert_eq!(
            (kept.outcome, &kept.subject, kept.map, kept.layer_instance),
            (failed.outcome(), &cities(&s), Some(s.map().instance_id()), cities_instance)
        );
        let record = s.diagnostics.records().into_iter().find(|r| Some(r.id) == notice.record()).unwrap();
        assert_eq!(record.failed, Some(kept));
        // A failure with no layer subject still records the map it ran in.
        s.run_detailed("select.zoomTo", &json!({})).unwrap_err();
        let map_only = s.notices.iter().rev().find(|n| n.error).and_then(|n| n.failed()).cloned().unwrap();
        assert_eq!((map_only.subject, map_only.map, map_only.layer_instance), (None, Some(s.map().instance_id()), None));
        // `Session::run` says the same error with nothing known beside it.
        s.run("layer.rename", &json!({"layer": "Cities", "name": ""})).unwrap_err();
        assert_eq!(s.notices.last().map(|n| (n.error, n.failed().is_none())), Some((true, true)));
    }

    #[test]
    fn given_file_rejects_credential_paths_and_keeps_filename_fallback() {
        assert_eq!(super::given_file(&json!({"path": "host=db user=u password=pa/ss"})), None);
        assert_eq!(
            super::given_file(&json!({"path": "host=db user=u password=pa/ss", "fileName": "roads.geojson"})).as_deref(),
            Some("roads.geojson")
        );
        assert_eq!(super::given_file(&json!({"fileName": "host=db user=u password=pa/ss"})), None);
        assert_eq!(super::given_file(&json!({"fileName": r"C:\data\password=secret@host\roads.geojson"})), None);
        assert_eq!(super::given_file(&json!({"fileName": r"C:\data\roads@2x.geojson"})).as_deref(), Some("roads@2x.geojson"));
        assert_eq!(super::given_file(&json!({"fileName": r"C:\Users\me@example.com\roads.geojson"})).as_deref(), Some("roads.geojson"));
        assert_eq!(super::given_file(&json!({"path": "postgresql://user:pw@db.invalid/gis"})).as_deref(), Some("gis"));
    }

    #[test]
    fn work_landing_is_said_as_the_command_asked_for() {
        let mut s = Session::new(sample::world_project());
        // A landing step's own check fails before any command runs: the notice is made, as the
        // command asked for, with what it was to add.
        let error = s
            .land_detailed("layer.addDownload", &json!({}), "layer.addUrl", Some("roads.geojson".into()), None, |_| {
                Err("no such download".into())
            })
            .unwrap_err();
        // The step reaches the network, so only the project is said to be as it was.
        assert_eq!(error.outcome(), Outcome::ProjectUnchanged);
        let notice = s.notices.last().cloned().unwrap();
        assert_eq!((notice.error, notice.command()), (true, Some("layer.addUrl")));
        assert_eq!(notice.failed().map(|f| (f.file.as_deref(), f.asked)), Some((Some("roads.geojson"), Some("layer.addUrl"))));
        // A command that ran and failed keeps its own account, said as the command asked for.
        let mark = s.notice_mark();
        s.land_detailed("layer.rename", &json!({"layer": "Cities", "name": ""}), "layer.addData", None, None, |s| {
            s.run("layer.rename", &json!({"layer": "Cities", "name": ""}))
        })
        .unwrap_err();
        let errors: Vec<_> = s.notices_since(mark).iter().filter(|n| n.error).cloned().collect();
        assert_eq!(errors.len(), 1, "said once");
        let kept = errors[0].failed().cloned().unwrap();
        // The history entry keeps the step's run and the command asked for.
        let record = s.diagnostics.records().into_iter().find(|record| Some(record.id) == errors[0].record()).unwrap();
        assert_eq!(record.run.map(|run| run.command).as_deref(), Some("layer.rename"));
        assert_eq!(record.failed.and_then(|failed| failed.asked), Some("layer.addData"));
        assert_eq!(
            (errors[0].command(), kept.outcome, kept.subject, kept.file),
            (Some("layer.addData"), Outcome::Unchanged, cities(&s), None)
        );
    }

    #[test]
    fn the_layer_is_the_one_the_command_or_its_tool_reads() {
        let mut s = Session::new(sample::world_project());
        // `project.rename` ignores `layer`.
        let failed = s.run_detailed("project.rename", &json!({"name": "", "layer": "Cities"})).unwrap_err();
        assert_eq!(failed.subject(), None, "{failed}");
        // `layer` names a dataset in the file, not the project's layer of that name.
        let failed = s.run_detailed("info.fileColumns", &json!({"path": "/no/such/data.gpkg", "layer": "Cities"})).unwrap_err();
        assert_eq!(failed.subject(), None, "{failed}");
        let failed = s.run_detailed("gp.run", &json!({"tool": "buffer", "params": {"input": "Cities", "distance": "x"}})).unwrap_err();
        assert_eq!(failed.subject().cloned(), cities(&s), "{failed}");
    }

    /// A tool's run names its tool beside the failure, and a command given a file names the file,
    /// for the front ends' headings; the error a program reads (message, code, subject, outcome) is
    /// as `Session::run` says it, with neither added.
    #[test]
    fn a_failure_keeps_the_tool_and_file_beside_the_error() {
        let mut s = Session::new(sample::world_project());
        let params = json!({"tool": "buffer", "params": {"input": "Cities", "distance": "x"}});
        let failed = s.run_detailed("gp.run", &params).unwrap_err();
        let kept = s.notices.last().and_then(|n| n.failed()).cloned().unwrap();
        assert_eq!((kept.tool.as_deref(), kept.file), (Some("Buffer"), None));
        assert_eq!(
            failed.to_json().as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()),
            Some(vec!["code".into(), "message".into(), "outcome".into(), "subject".into()])
        );
        assert_eq!(failed.message(), s.run("gp.run", &params).unwrap_err());
        // A script's step is not what the script is named by.
        let script = "gp.run {\"tool\":\"buffer\",\"params\":{\"input\":\"Cities\",\"distance\":\"x\"}}";
        s.run_detailed("script.run", &json!({"script": script})).unwrap_err();
        assert_eq!(s.notices.iter().rev().find_map(|n| n.failed()).map(|f| f.tool.clone()), Some(None));
        s.run_detailed("layer.addData", &json!({"path": "/no/such/parcels.geojson"})).unwrap_err();
        let kept = s.notices.last().and_then(|n| n.failed()).cloned().unwrap();
        assert_eq!((kept.tool, kept.file.as_deref()), (None, Some("parcels.geojson")));
        // An address with a login and no path names no file, and a secret-shaped file name is redacted.
        s.run_detailed("layer.addData", &json!({"path": "https://user:secret@example.invalid"})).unwrap_err();
        let kept = s.notices.last().and_then(|n| n.failed()).cloned().unwrap();
        assert_eq!(kept.file, None);
        s.run_detailed("layer.addData", &json!({"path": "/no/such/token=secret"})).unwrap_err();
        let kept = s.notices.last().and_then(|n| n.failed()).cloned().unwrap();
        assert_eq!(kept.file.as_deref(), Some("[REDACTED]"));
        // Add Data from text is given its file's name, not a path.
        s.run_detailed("layer.addDataText", &json!({"fileName": "sites.geojson", "text": "not geojson"})).unwrap_err();
        let kept = s.notices.last().and_then(|n| n.failed()).cloned().unwrap();
        assert_eq!(kept.file.as_deref(), Some("sites.geojson"));
        // A name given with a Windows folder is read as the importer reads it, on any system.
        s.run_detailed("layer.addDataText", &json!({"fileName": r"C:\uploads\roads.geojson", "text": "not geojson"})).unwrap_err();
        let kept = s.notices.last().and_then(|n| n.failed()).cloned().unwrap();
        assert_eq!(kept.file.as_deref(), Some("roads.geojson"));
        // Given both, the path is the file.
        s.run_detailed("layer.addDataText", &json!({"path": "/no/such/roads.geojson", "fileName": "sites.geojson", "text": "x"}))
            .unwrap_err();
        let kept = s.notices.last().and_then(|n| n.failed()).cloned().unwrap();
        assert_eq!(kept.file.as_deref(), Some("roads.geojson"));
        // A gp.run refusal before execution (missing required parameter) still names its tool.
        s.run_detailed("gp.run", &json!({"tool": "buffer", "params": {"distance": 10}})).unwrap_err();
        let kept = s.notices.last().and_then(|n| n.failed()).cloned().unwrap();
        assert_eq!(kept.tool.as_deref(), Some("Buffer"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refused_gp_finish_from_another_caller_leaks_no_layer_or_tool() {
        let mut s = Session::new(sample::world_project());
        let run = crate::cmd::gp::tool_start(&mut s, "buffer", &json!({"input": "Cities", "distance": 10})).unwrap();
        let id = run.id;
        let control = rustgis_analysis::control::Control::stoppable();
        control.cancel();
        let done = run.run(&control);
        crate::cmd::gp::tool_complete(&mut s, id, done).unwrap();
        let observed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = observed.clone();
        s.on_run = Some(Box::new(move |run| {
            if let Some(run) = run {
                sink.lock().unwrap().push((run.tool.clone(), run.target.clone()));
            }
        }));
        let failed = s.run_scoped(agent(), &Call::command("gp.finish", json!({"id": id}))).unwrap_err();
        assert!(failed.message().contains("belongs to another caller"), "{failed}");
        assert_eq!(failed.subject(), None, "{failed}");
        let kept = s.notices.last().and_then(|n| n.failed()).cloned().unwrap();
        assert_eq!(kept.tool, None);
        assert_eq!(observed.lock().unwrap().as_slice(), &[(None, None)]);
    }

    #[test]
    fn a_tool_run_target_drops_file_paths_and_keeps_project_names() {
        let mut s = Session::new(sample::world_project());
        // A table in the project heads the run as a layer in the map in view does; a layer of
        // another map doesn't, as the tool would read that name as a file.
        s.project
            .tables
            .push(crate::project::Table::new(9001, rustgis_data::Dataset::new("records", rustgis_data::GeometryType::None, vec![])));
        assert_eq!(s.tool_run_target(&json!({"input": "records"})).as_deref(), Some("records"));
        assert_eq!(s.tool_run_target(&json!({"input": "Cities"})).as_deref(), Some("Cities"));
        s.run("map.new", &json!({"name": "Other"})).unwrap();
        assert_eq!(s.tool_run_target(&json!({"input": "Cities"})), None);
        s.run("map.activate", &json!({"name": "World"})).unwrap();
        s.run_detailed("gp.run", &json!({"tool": "buffer", "params": {"input": "Cities", "distance": "x"}})).unwrap_err();
        let record = s.diagnostics.records().into_iter().last().unwrap();
        assert_eq!(record.run.as_ref().and_then(|r| r.target.as_deref()), Some("Cities"));
        s.run_detailed("gp.run", &json!({"tool": "buffer", "params": {"input": "/tmp/secret/roads.geojson", "distance": "x"}}))
            .unwrap_err();
        let record = s.diagnostics.records().into_iter().last().unwrap();
        assert_eq!(record.run.as_ref().and_then(|r| r.target.as_deref()), None);
        s.run_detailed(
            "gp.run",
            &json!({"tool": "buffer", "params": {"input": "https://user:pw@example.invalid/a.geojson", "distance": "x"}}),
        )
        .unwrap_err();
        let record = s.diagnostics.records().into_iter().last().unwrap();
        assert_eq!(record.run.as_ref().and_then(|r| r.target.as_deref()), None);
        s.run_detailed("gp.run", &json!({"tool": "buffer", "params": {"input": "parcels.geojson", "distance": "x"}})).unwrap_err();
        let record = s.diagnostics.records().into_iter().last().unwrap();
        assert_eq!(record.run.as_ref().and_then(|r| r.target.as_deref()), None);
    }

    #[test]
    fn a_step_of_a_script_names_no_layer() {
        let mut s = Session::new(sample::world_project());
        let script = "gp.run {\"tool\":\"buffer\",\"params\":{\"input\":\"Cities\",\"distance\":100}}\nlayer.rename {\"layer\":\"Countries\",\"name\":\"\"}";
        let failed = s.run_detailed("script.run", &json!({"script": script})).unwrap_err();
        assert_eq!(failed.subject(), None, "{failed}");
        let failed = s.run_scoped(agent(), &Call::script(script)).unwrap_err();
        assert_eq!(failed.subject(), None, "{failed}");
    }

    #[test]
    fn what_a_rollback_leaves_is_not_called_unchanged() {
        let mut s = Session::new(sample::world_project());
        s.run("layer.rename", &json!({"layer": "Cities", "name": "Towns"})).unwrap();
        // The project comes back, but the step stays on Redo.
        let failed = s.run_detailed("script.run", &json!({"script": "edit.undo {}\nproject.rename {\"name\":\"\"}"})).unwrap_err();
        assert_eq!(failed.outcome(), Outcome::NotStated, "{failed}");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_save_kept_by_a_failed_script_is_not_called_unchanged() {
        let dir = std::env::temp_dir().join(format!("rustgis-failure-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Session::new(sample::world_project());
        s.run("project.saveAs", &json!({"path": dir.join("a.rgis")})).unwrap();
        s.run("layer.rename", &json!({"layer": "Cities", "name": "Towns"})).unwrap();
        let failed = s.run_detailed("script.run", &json!({"script": "project.save {}\nproject.rename {\"name\":\"\"}"})).unwrap_err();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(failed.outcome(), Outcome::NotStated, "{failed}");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_failure_claims_no_more_than_is_known() {
        let mut s = Session::new(sample::world_project());
        let missing = std::env::temp_dir().join("rustgis-no-such-folder").join("x");
        let add = s.run_detailed("layer.addData", &json!({"path": missing.with_extension("geojson")})).unwrap_err();
        assert_eq!(add.outcome(), Outcome::ProjectUnchanged, "{add}");
        // An export, a save or an open changes no more of the project than `Standing` sees.
        let export = s.run_detailed("share.exportMap", &json!({"path": missing.with_extension("png")})).unwrap_err();
        assert_eq!((export.outcome(), export.code()), (Outcome::ProjectUnchanged, Some(ErrorCode::FileNotFound)), "{export}");
        let open = s.run_detailed("project.open", &json!({"path": missing.with_extension("rgis")})).unwrap_err();
        assert_eq!((open.outcome(), open.code()), (Outcome::ProjectUnchanged, Some(ErrorCode::FileNotFound)), "{open}");
        let pkg = s.run_detailed("project.open", &json!({"path": missing.with_extension("rgispkg")})).unwrap_err();
        assert_eq!((pkg.outcome(), pkg.code()), (Outcome::ProjectUnchanged, Some(ErrorCode::FileNotFound)), "{pkg}");
    }

    #[test]
    fn a_view_command_that_changes_selection_before_failing_is_not_project_unchanged() {
        let mut s = Session::new(sample::world_project());
        s.registry.commands.push(
            crate::CommandSpec::new("test.selectThenFail", "Select Then Fail", "Test", |s, _| {
                if let Some(id) = s.map().layer_by_name("Cities").map(|l| l.id)
                    && let Some(layer) = s.map_mut().layer_mut(id)
                {
                    layer.selection = vec![0];
                }
                Err("boom".into())
            })
            .effects(Effects::NONE.with(crate::policy::Effect::Files))
            .view(),
        );
        let failed = s.run_detailed("test.selectThenFail", &Value::Null).unwrap_err();
        assert_eq!(failed.outcome(), Outcome::NotStated, "{failed}");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn everyday_failures_say_their_code() {
        struct RemoveOnDrop(std::path::PathBuf);
        impl Drop for RemoveOnDrop {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let missing = std::env::temp_dir().join("rustgis-no-such-folder");
        let unknown = RemoveOnDrop(std::env::temp_dir().join(format!("rustgis-unknown-{}.xyzzy", std::process::id())));
        std::fs::write(&unknown.0, "x").unwrap();
        let cases = [
            ("layer.addData", json!({"path": missing.join("roads.gpkg")}), ErrorCode::FileNotFound),
            ("layer.addData", json!({"path": &unknown.0}), ErrorCode::UnsupportedFormat),
            ("layer.rename", json!({"layer": "Cities", "name": " "}), ErrorCode::MissingParameter),
            ("select.byAttributes", json!({"layer": "Cities", "where": "nofield > 3"}), ErrorCode::FieldNotFound),
            ("edit.addField", json!({"layer": "Cities", "name": "name", "type": "text"}), ErrorCode::InvalidParameter),
            ("edit.convertField", json!({"layer": "Cities", "field": "name", "type": "blob"}), ErrorCode::InvalidParameter),
            ("gp.run", json!({}), ErrorCode::MissingParameter),
            ("gp.batch", json!({}), ErrorCode::MissingParameter),
            ("gp.run", json!({"tool": "buffer", "params": {"input": "Cities", "distance": "x"}}), ErrorCode::InvalidParameter),
            ("gp.run", json!({"tool": "buffer", "params": {"input": "Nowhere", "distance": 10}}), ErrorCode::LayerNotFound),
            ("gp.run", json!({"tool": "buffer", "params": {"distance": 10}}), ErrorCode::MissingParameter),
            ("gp.run", json!({"tool": "bufer", "params": {}}), ErrorCode::UnknownTool),
            ("select.zoomTo", json!({}), ErrorCode::NothingSelected),
            ("project.open", json!({}), ErrorCode::MissingParameter),
        ];
        for (id, params, code) in cases {
            let mut s = Session::new(sample::world_project());
            let failed = s.run_detailed(id, &params).unwrap_err();
            assert_eq!(failed.code(), Some(code), "{id}: {failed}");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn remaining_field_raster_and_convert_field_codes() {
        struct RemoveOnDrop(std::path::PathBuf);
        impl Drop for RemoveOnDrop {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let unknown = RemoveOnDrop(std::env::temp_dir().join(format!("rustgis-unsupported-raster-{}.xyzzy", std::process::id())));
        std::fs::write(&unknown.0, "x").unwrap();

        let direct_read = crate::cmd::raster::read_raster_as(unknown.0.to_str().unwrap(), None, false, false, None).err().unwrap();
        assert_eq!(ErrorCode::from_message(&direct_read), Some(ErrorCode::UnsupportedFormat), "{direct_read}");
        let bytes_err = rustgis_data::raster::read_bytes("unknown.xyzzy", b"x").unwrap_err();
        assert_eq!(ErrorCode::from_message(&bytes_err.with_context("unknown.xyzzy")), Some(ErrorCode::UnsupportedFormat));

        let missing_tif = std::env::temp_dir().join("rustgis-no-such-folder").join("tile.tif");
        let cases = [
            ("stac.addMosaic", json!({"path": &unknown.0}), ErrorCode::UnsupportedFormat),
            ("raster.mosaic", json!({"inputs": [&missing_tif, &missing_tif]}), ErrorCode::FileNotFound),
            ("edit.convertField", json!({"layer": "Cities", "field": "name"}), ErrorCode::MissingParameter),
            ("edit.convertField", json!({"layer": "Cities", "field": "name", "type": 5}), ErrorCode::InvalidParameter),
            ("data.domain", json!({"layer": "Cities", "field": "nofield", "min": 0, "max": 5}), ErrorCode::FieldNotFound),
            ("data.domain", json!({"layer": "Cities", "field": "nofield", "clear": true}), ErrorCode::FieldNotFound),
            (
                "gp.run",
                json!({"tool": "kernelDensity", "params": {"input": "Cities", "crs": "EPSG:3857", "field": "nofield"}}),
                ErrorCode::FieldNotFound,
            ),
            (
                "gp.run",
                json!({"tool": "serviceArea", "params": {"network": "Rivers", "facilities": "Cities", "costField": "nofield", "breaks": "1000"}}),
                ErrorCode::FieldNotFound,
            ),
            (
                "analysis.route",
                json!({"layer": "Rivers", "from": [0.0, 0.0], "to": [1.0, 1.0], "costField": "nofield"}),
                ErrorCode::FieldNotFound,
            ),
            ("analysis.simulate", json!({"layer": "Countries", "field": "nofield"}), ErrorCode::FieldNotFound),
        ];
        for (id, params, code) in cases {
            let mut s = Session::new(sample::world_project());
            let failed = s.run_detailed(id, &params).unwrap_err();
            assert_eq!(failed.code(), Some(code), "{id}: {failed}");
            if id == "edit.convertField" && params.get("type") == Some(&json!(5)) {
                assert!(failed.message().contains("type must be text"), "{failed}");
            }
        }

        // Background preparation for edit.convertField returns the same coded type errors.
        for (params, code, expected) in [
            (json!({"layer": "Cities", "field": "name"}), ErrorCode::MissingParameter, "type is required"),
            (json!({"layer": "Cities", "field": "name", "type": 5}), ErrorCode::InvalidParameter, "type must be text"),
            (json!({"layer": "Cities", "field": "name", "type": "blob"}), ErrorCode::InvalidParameter, "isn't a type"),
        ] {
            let mut s = Session::new(sample::world_project());
            let err = match crate::cmd::reads::read_ahead(&mut s, "edit.convertField", &params) {
                Ok(_) => panic!("expected read_ahead error for {params}"),
                Err(e) => e,
            };
            assert_eq!(ErrorCode::from_message(&err), Some(code), "{params}: {err}");
            assert!(err.contains(expected), "{params}: {err}");
        }
    }

    #[test]
    fn a_failed_script_is_taken_back_whole() {
        let mut s = Session::new(sample::world_project());
        let script = "layer.rename {\"layer\":\"Cities\",\"name\":\"Towns\"}\nlayer.rename {\"layer\":\"Towns\",\"name\":\"\"}";
        let failed = s.run_scoped(agent(), &Call::script(script)).unwrap_err();
        assert_eq!((failed.outcome(), failed.subject()), (Outcome::Unchanged, None), "{failed}");
        assert!(cities(&s).is_some());
    }

    #[test]
    fn a_refused_call_does_not_reveal_whether_a_layer_exists() {
        let mut s = Session::new(sample::world_project());
        let refuse = Scope::agent(AgentAccess::Refuse, false, "test-refuse", None, std::sync::Arc::new(Live));
        let ask = Scope::assistant(1, std::sync::Arc::new(Live)).with_access(AssistantAccess::Ask);
        let export = |layer: &str| Call::command("share.exportLayer", json!({"layer": layer, "path": "/tmp/out.geojson"}));
        for scope in [Scope::peer(), refuse, ask] {
            let existing = s.run_scoped(scope.clone(), &export("Cities")).unwrap_err();
            let missing = s.run_scoped(scope, &export("Nowhere")).unwrap_err();
            assert_eq!((existing.subject(), missing.subject()), (None, None), "existing={existing}, missing={missing}");
        }
        let existing = s.run_scoped(Scope::peer(), &Call::command("layer.rename", json!({"layer": "Cities", "name": "x"}))).unwrap_err();
        let missing = s.run_scoped(Scope::peer(), &Call::command("layer.rename", json!({"layer": "Nowhere", "name": "x"}))).unwrap_err();
        assert_eq!((existing.subject(), missing.subject()), (None, None));
    }

    /// Explicit missing-field lookups keep their diagnostics across styling, inspection and export
    /// preparation; a refused request changes neither data nor the pending way back.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn named_field_refusals_keep_their_code_and_leave_state_alone() {
        use rustgis_data::error::ErrorCode;
        use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};
        let mut s = Session::new(crate::Project::default());
        let fields = vec![Field::new("name", FieldType::Text), Field::new("n", FieldType::Double)];
        let mut ds = Dataset::new("Fields", GeometryType::Point, fields.clone());
        ds.push(Some(Geometry::Point(Coord::new(1.0, 1.0))), vec![Cell::Text("A".into()), Cell::Float(10.0)]);
        ds.push(Some(Geometry::Point(Coord::new(2.0, 2.0))), vec![Cell::Text("B".into()), Cell::Float(20.0)]);
        let id = s.map_mut().add_dataset(ds);
        let mut table = Dataset::new("Rows", GeometryType::None, fields);
        table.push(None, vec![Cell::Text("A".into()), Cell::Float(10.0)]);
        s.project.tables.push(crate::project::Table::new(9001, table));
        s.run("layer.symbology", &json!({"layer": id, "type": "unique", "field": "name"})).unwrap();
        s.run("layer.rename", &json!({"layer": id, "name": "Temporary"})).unwrap();
        assert!(s.undo());
        let project = serde_json::to_value(&s.project).unwrap();
        let history = (s.undo_depth(), s.redo_labels().collect::<Vec<_>>(), s.dirty());
        let mut errors = Vec::new();
        for (command, params) in [
            ("layer.markerRotation", json!({"layer": id, "field": "gone"})),
            ("labels.field", json!({"layer": id, "field": "gone"})),
            ("layer.sizeBy", json!({"layer": id, "field": "gone"})),
            ("layer.diagram", json!({"layer": id, "kind": "pie", "fields": ["gone"], "size": 8})),
            ("layer.classStyle", json!({"layer": id, "create": true, "field": "gone", "value": "C", "color": "#123456"})),
            ("table.statistics", json!({"layer": id, "field": " gone "})),
            ("info.chart", json!({"layer": id, "group": " gone "})),
            ("info.chart", json!({"layer": id, "group": "name", "statistic": "sum", "field": "gone"})),
            ("info.chart", json!({"layer": id, "form": "scatter", "x": "gone", "y": "n"})),
        ] {
            let error = s.run(command, &params).unwrap_err();
            assert!(error.ends_with("no field named 'gone'"), "{command}: {error}");
            errors.push(ErrorCode::from_message(&error));
            assert_eq!(serde_json::to_value(&s.project).unwrap(), project, "{command}");
            assert_eq!((s.undo_depth(), s.redo_labels().collect::<Vec<_>>(), s.dirty()), history, "{command}");
        }
        for (command, params) in [
            ("table.statistics", json!({"layer": id, "field": "gone"})),
            ("info.chart", json!({"layer": id, "group": "gone"})),
            ("layer.sizeBy", json!({"layer": id, "field": "gone"})),
        ] {
            let ahead = crate::cmd::reads::read_ahead(&mut s, command, &params).unwrap();
            assert!(!ahead.reads(), "{command}: a missing field needs no worker");
            let read = ahead.run(&rustgis_analysis::control::Control::new()).unwrap();
            let error = crate::cmd::reads::read_land(&mut s, read).unwrap_err();
            assert!(error.ends_with("no field named 'gone'"), "{command}: {error}");
            errors.push(ErrorCode::from_message(&error));
            assert_eq!(serde_json::to_value(&s.project).unwrap(), project);
            assert_eq!((s.undo_depth(), s.redo_labels().collect::<Vec<_>>(), s.dirty()), history);
        }
        let path = std::env::temp_dir().join(format!("rustgis-named-field-{}.csv", std::process::id()));
        assert!(!path.exists(), "the test owns a new output path");
        let params = json!({"table": "Rows", "path": path, "sort": [{"field": "gone"}]});
        for ahead in [false, true] {
            let error = if ahead {
                crate::cmd::exports::export_start(&mut s, "share.exportTable", &params).err().unwrap()
            } else {
                s.run("share.exportTable", &params).unwrap_err()
            };
            assert!(error.ends_with("no field named 'gone'"), "{error}");
            errors.push(ErrorCode::from_message(&error));
            assert!(!path.exists());
            assert_eq!(serde_json::to_value(&s.project).unwrap(), project);
            assert_eq!((s.undo_depth(), s.redo_labels().collect::<Vec<_>>(), s.dirty()), history);
        }
        // Existing field names still work, including the inspectors' surrounding-space fallback.
        assert_eq!(s.run("table.statistics", &json!({"layer": id, "field": " n "})).unwrap()["mean"], 15.0);
        assert!(s.run("info.chart", &json!({"layer": id, "group": " name "})).is_ok());
        for (command, params) in [
            ("layer.markerRotation", json!({"layer": id, "field": "n"})),
            ("labels.field", json!({"layer": id, "field": "name"})),
            ("layer.sizeBy", json!({"layer": id, "field": "n"})),
            ("layer.diagram", json!({"layer": id, "kind": "pie", "fields": ["n"], "size": 8})),
            ("layer.classStyle", json!({"layer": id, "create": true, "field": "name", "value": "C", "color": "#123456"})),
        ] {
            let depth = s.undo_depth();
            s.run(command, &params).unwrap();
            assert_eq!(s.undo_depth(), depth + 1, "{command}");
            assert!(s.undo());
        }
        let params = json!({"table": "Rows", "path": path, "sort": [{"field": "name"}]});
        s.run("share.exportTable", &params).unwrap();
        assert!(path.is_file());
        std::fs::remove_file(&path).unwrap();
        assert_eq!(errors, vec![Some(ErrorCode::FieldNotFound); 14]);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn background_start_keeps_the_layer_and_compares_the_project() {
        let mut s = Session::new(sample::world_project());
        let map_id = s.map().instance_id();
        let cities_layer = s.map().layer_by_name("Cities").unwrap();
        let cities_id = cities_layer.id;
        let cities_instance = cities_layer.instance_id();
        let countries_key = crate::policy::LayerKey::of(s.map(), s.map().layer_by_name("Countries").unwrap());

        // Refused before work begins: keeps the named layer and reports Outcome::Unchanged.
        let mark = s.begin_background_start("share.exportLayer", &json!({"layer": "Cities", "path": "/tmp/out.geojson"}));
        let busy: crate::CmdResult = Err("Export Features is still running".into());
        s.end_background_start(mark, &busy);
        let notice = s.notices.last().cloned().unwrap();
        let kept = notice.failed().cloned().unwrap();
        assert_eq!(notice.command(), Some("share.exportLayer"));
        assert_eq!(
            (kept.outcome, &kept.subject, kept.map, kept.layer_instance),
            (Outcome::Unchanged, &Some(Subject::Layer { id: cities_id }), Some(map_id), Some(cities_instance))
        );
        let record = s.diagnostics.records().into_iter().find(|r| Some(r.id) == notice.record()).unwrap();
        assert_eq!(record.failed, Some(kept));

        // Save reaching its preparer before finding no path still reports Outcome::Unchanged.
        let mark = s.begin_background_start("project.save", &json!({}));
        s.attempt.began = true;
        let no_path: crate::CmdResult = Err(ErrorCode::ProjectPathRequired.message("no path"));
        s.end_background_start(mark, &no_path);
        assert_eq!(s.notices.last().and_then(|n| n.failed()).map(|f| f.outcome), Some(Outcome::Unchanged));

        // Any other failure after work began (or when disturbed) leaves the outcome unstated,
        // and `attempt.layer` overrides the layer captured before start.
        let mark = s.begin_background_start("share.exportLayer", &json!({"path": "/tmp/out.geojson"}));
        s.attempt.began = true;
        s.attempt.layer = Some(countries_key);
        let failed: crate::CmdResult = Err("preparer failed".into());
        s.end_background_start(mark, &failed);
        let kept = s.notices.last().and_then(|n| n.failed()).cloned().unwrap();
        assert_eq!(
            (kept.outcome, kept.subject, kept.map, kept.layer_instance),
            (Outcome::NotStated, Some(Subject::Layer { id: countries_key.id }), Some(countries_key.map), Some(countries_key.instance))
        );

        // Replacing the project during a start still publishes the error notice without attaching
        // a `Failed` bound to the closed project.
        let stale_on = crate::StartedOn::new(s.opened, map_id, Some(countries_key));
        let mark = s.begin_background_start("project.save", &json!({}));
        s.opened += 1;
        let notice_mark = s.notice_mark();
        let replaced_err: crate::CmdResult = Err("replaced during start".into());
        s.end_background_start(mark, &replaced_err);
        let notice = s.notices_since(notice_mark).last().cloned().unwrap();
        assert!(notice.error && notice.text == "replaced during start");
        assert!(notice.failed().is_none());
        let record = s.diagnostics.records().into_iter().find(|r| Some(r.id) == notice.record()).unwrap();
        assert_eq!((record.source.as_str(), record.failed), ("project.save", None));

        // A late background failure from a closed project does not attach or publish onto the new one.
        let before = s.notice_mark();
        s.keep_background_failure(before, "share.exportLayer", "late failure", stale_on, Outcome::ProjectUnchanged);
        assert!(s.notices_since(before).is_empty());
    }
}
