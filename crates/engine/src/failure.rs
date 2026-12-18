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

    /// Runs `f`, a command or script with `params`, and adds to its error what is known of it. A
    /// step of another command keeps its text only: what it left is the outer command's to say.
    pub(crate) fn run_attempt(&mut self, id: &str, params: &Value, f: impl FnOnce(&mut Self) -> CmdResult) -> RunResult {
        if self.depth > 0 {
            return f(self).map_err(Into::into);
        }
        // Only hash selections for view commands whose declared effects qualify for the
        // `only_reads_and_writes_out` path, keeping mutating and in-project calls O(1) in selection size.
        let track_selections = self.registry.get(id).is_some_and(|spec| only_reads_and_writes_out(spec, spec.effects));
        let before = self.standing(track_selections);
        // A style still loading is followed before the command, outside it: it may fetch.
        self.attempt = Attempt { disturbed: self.style_view.is_some(), ..Attempt::default() };
        let mark = self.notice_mark();
        let result = f(self);
        let attempt = std::mem::take(&mut self.attempt);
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
            self.keep_failed(mark, error);
        }
        result
    }

    /// Keeps what is known of `error` with the notice its run said it in, since `mark`, and with
    /// that notice's history entry, so the front ends can say what it left and offer what fixes it.
    fn keep_failed(&mut self, mark: u64, error: &CmdError) {
        let text = Self::redacted(error.message());
        let subject = error.subject().cloned();
        let map = self.map().instance_id();
        let layer_instance = match &subject {
            Some(Subject::Layer { id }) => self.map().layer(*id).map(|layer| layer.instance_id()),
            None => None,
        };
        let failed = Failed { outcome: error.outcome(), subject, map: Some(map), layer_instance };
        let since = usize::try_from(self.notices_given.saturating_sub(mark)).unwrap_or(usize::MAX).min(self.notices.len());
        let start = self.notices.len() - since;
        let said = self.notices.iter_mut().skip(start).rev().find(|notice| notice.error && notice.text == text.as_str());
        if let Some(notice) = said {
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
}
