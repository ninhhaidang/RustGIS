//! What a failed command is known to have left, worked out where commands run rather than said by
//! each of them.

use rustgis_data::cmd_error::{CmdError, Outcome};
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
    cameras: Vec<(u64, Camera)>,
}

/// Whether `layer` in the parameters of `spec` is its own, not a key it ignores.
pub(crate) fn reads_layer(spec: &CommandSpec) -> bool {
    // One that reads a file's or service's dataset by `layer` names none of the project's.
    !crate::cmd::layer::external_dataset_selector(spec.id) && spec.param_keys().is_none_or(|keys| keys.contains(&"layer"))
}

impl Session {
    fn standing(&self) -> Standing {
        Standing {
            project: self.restored(),
            saved: self.saved,
            undo: self.undo.len(),
            redo: self.redo.len(),
            active_map: self.map().instance_id(),
            cameras: self.project.maps.iter().map(|map| (map.instance_id(), map.camera)).collect(),
        }
    }

    /// Runs a command as [`Session::run`] does, and says with its error what is known of the
    /// failure: the code, the layer it was run on and what it left.
    pub fn run_detailed(&mut self, id: &str, params: &Value) -> RunResult {
        self.run_attempt(id, params, |s| s.run(id, params))
    }

    /// Runs `f`, a command or script with `params`, and adds to its error what is known of it. A
    /// step of another command keeps its text only: what it left is the outer command's to say.
    pub(crate) fn run_attempt(&mut self, id: &str, params: &Value, f: impl FnOnce(&mut Self) -> CmdResult) -> RunResult {
        if self.depth > 0 {
            return f(self).map_err(Into::into);
        }
        let before = self.standing();
        // A style still loading is followed before the command, outside it: it may fetch.
        self.attempt = Attempt { disturbed: self.style_view.is_some(), ..Attempt::default() };
        let result = f(self);
        let attempt = std::mem::take(&mut self.attempt);
        result.map_err(|message| {
            let spec = self.registry.get(id).copied();
            let reach = attempt.reach.union(spec.map_or(Effects::NONE, |spec| spec.effects));
            let known = (!attempt.began || attempt.rolled_back) && !attempt.disturbed && self.standing() == before;
            let outcome = match (known, reach.reaches_outside_project()) {
                (false, _) => Outcome::NotStated,
                (true, true) => Outcome::ProjectUnchanged,
                (true, false) => Outcome::Unchanged,
            };
            let layer = match attempt.layer {
                // Layer ids are a map's own, so one of another map can't be named by its id.
                Some(key) => (key.map == self.map().instance_id() && key.get(self).is_some()).then_some(key.id),
                // Refused before it ran: the layer it names, only for the native user scope so
                // policy refusals do not reveal whether a named layer exists.
                None => spec
                    .filter(|spec| {
                        !attempt.began && self.policy_user() && reads_layer(spec) && !params.get("layer").is_some_and(Value::is_array)
                    })
                    .and_then(|spec| self.named_condition_layer(&spec, params)),
            };
            CmdError::new(message, layer.map(|id| Subject::Layer { id }), outcome)
        })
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
        assert_eq!(failed.code(), None);
        // Refused before it ran.
        let failed = s.run_detailed("layer.rename", &json!({"layer": "Nowhere", "name": "x"})).unwrap_err();
        assert_eq!((failed.outcome(), failed.subject(), failed.code()), (Outcome::Unchanged, None, Some(ErrorCode::LayerNotFound)));
        let failed = s.run_detailed("no.such", &Value::Null).unwrap_err();
        assert_eq!((failed.outcome(), failed.code()), (Outcome::Unchanged, Some(ErrorCode::UnknownCommand)));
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
        // An export's command makes no copy of the project to go back to.
        let export = s.run_detailed("share.exportMap", &json!({"path": missing.with_extension("png")})).unwrap_err();
        assert_eq!(export.outcome(), Outcome::NotStated, "{export}");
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
}
