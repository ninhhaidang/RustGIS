//! Public dispatch, frozen consent and owned late work share the engine's permission outcome.
#![expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
use super::*;
use crate::policy::{AgentAccess, AssistantAccess, Call, Effects, Outcome, Pending, Revocation, Scope};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

struct Live(AtomicBool);
impl Revocation for Live {
    fn allows(&self, _: Effects) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}
fn assistant(id: u64) -> (Scope, Arc<Live>) {
    let live = Arc::new(Live(AtomicBool::new(true)));
    (Scope::assistant(id, live.clone()), live)
}
/// A new folder of its own under the system's temporary folder, removed however the test ends.
struct TempFolder(std::path::PathBuf);
impl TempFolder {
    fn new(name: &str) -> Self {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("rustgis-policy-{name}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn outside_agent(level: AssistantAccess) -> Scope {
    Scope::agent(AgentAccess::Level(level), true, "outside", Some("outside".into()), Arc::new(Live(AtomicBool::new(true))))
}

fn pending(s: &Session, scope: &Scope, call: &Call) -> Pending {
    match s.review(scope, call) {
        Outcome::NeedsApproval(p) => p,
        Outcome::Refused(e) => panic!("refused instead of a review: {e}"),
        Outcome::Allowed => panic!("the external operation needs approval"),
    }
}

#[test]
fn permission_policy_terminal_codes_distinguish_asking_from_denial() {
    use rustgis_data::error::ErrorCode;
    let mut s = world();
    let path = std::env::temp_dir().join(format!("rustgis-policy-terminal-{}.rgis", std::process::id()));
    assert!(!path.exists());
    let call = Call::command("project.saveAs", json!({"path":path}));
    let before = serde_json::to_value(&s.project).unwrap();
    let depth = s.undo_depth();
    let ask = Scope::agent(AgentAccess::Review, false, "terminal", None, Arc::new(Live(AtomicBool::new(true))));
    let deny = Scope::agent(AgentAccess::Refuse, false, "terminal", None, Arc::new(Live(AtomicBool::new(true))));
    // A review remains a successful approval-card flow, with no operation performed.
    let approval = pending(&s, &ask, &call);
    assert!(!approval.review().remember);
    let script = Call::script(&format!("project.saveAs {}", json!({"path":path})));
    let mut codes = Vec::new();
    for call in [&call, &script] {
        for (scope, detail) in
            [(ask.clone(), "This call can't ask for your approval"), (deny.clone(), "these actions are reserved to the user")]
        {
            let error = s.run_scoped(scope, call).unwrap_err();
            codes.push(ErrorCode::from_message(&error).map(|c| c.spec().id));
            assert!(error.contains(detail), "{error}");
            assert!(!error.contains(path.to_str().unwrap()), "the policy refusal must not expose the save path: {error}");
            assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
            assert_eq!(s.undo_depth(), depth);
            assert!(!path.exists());
        }
    }
    let error = match s.review(&deny, &call) {
        Outcome::Refused(error) => error,
        _ => panic!("denied policy cannot offer approval"),
    };
    codes.push(ErrorCode::from_message(&error).map(|c| c.spec().id));
    // Project edits still run for either principal, and Undo remains usable.
    for scope in [ask, deny] {
        s.run_scoped(scope.clone(), &Call::command("layer.rename", json!({"layer":"Cities","name":"Towns"}))).unwrap();
        assert!(s.map().layers.iter().any(|l| l.name == "Towns"));
        s.run_scoped(scope, &Call::command("edit.undo", json!({}))).unwrap();
        assert!(s.map().layers.iter().any(|l| l.name == "Cities"));
        assert!(!s.map().layers.iter().any(|l| l.name == "Towns"));
        assert_eq!(s.undo_depth(), depth);
    }
    assert_eq!(
        codes,
        [
            Some("error.approval-required"),
            Some("error.operation-not-permitted"),
            Some("error.approval-required"),
            Some("error.operation-not-permitted"),
            Some("error.operation-not-permitted"),
        ]
    );
}

/// A MapLibre style file on this computer (#2388) is a file read as well as the network reach
/// every tile layer has; a style by its web address is not.
#[test]
fn permission_policy_a_local_style_file_reads_files() {
    use crate::policy::{Effect, command_effects};
    let s = Session::new(Project::default());
    let spec = s.registry.get("map.addTiles").unwrap();
    for (params, files) in [
        (json!({"url":"/home/me/maps/topo.json","kind":"style"}), true),
        (json!({"url":"C:\\Maps\\topo.json"}), true),
        (json!({"url":"https://maps.invalid/style.json"}), false),
    ] {
        let effects = command_effects(spec, &params);
        assert_eq!(effects.contains(Effect::Files), files, "{params}");
        assert!(effects.contains(Effect::Network), "{params}");
    }
}

/// Reload's implicit local-file access uses the same grants as explicit file commands.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_reload_requires_file_authority_in_every_ingress() {
    if isolate_process_test("tests::permission_policy::permission_policy_reload_requires_file_authority_in_every_ingress") {
        return;
    }
    use crate::policy::{AgentAccess, Effect, command_effects};
    let path = grid_fgb("policy-reload-grants", 2);
    let mut s = Session::new(Project::default());
    let id = s.run("layer.addData", &json!({"path":path,"stream":true})).unwrap()["layer"].as_u64().unwrap() as u32;
    let params = json!({"layer":id});
    let call = Call::command("layer.reloadData", params.clone());
    assert!(command_effects(s.registry.get("layer.reloadData").unwrap(), &params).contains(Effect::Files));
    let source = s.map().layer(id).unwrap().source.clone().unwrap();
    let depth = s.undo_depth();
    let (scope, _) = assistant(14770);
    let approved = pending(&s, &scope, &call);
    assert!(approved.review().steps.iter().any(|step| step.starts_with("layer.reloadData ")));
    assert!(s.run_scoped(scope.clone(), &call).is_err());
    assert!(s.map().layer(id).unwrap().source.as_ref().unwrap().same_opening(&source));
    assert_eq!(s.undo_depth(), depth);
    s.run_permitted(scope.clone(), approved.allow(), &call).unwrap();
    assert!(!s.map().layer(id).unwrap().source.as_ref().unwrap().same_opening(&source));

    let task = json!({"name":"Reload linked data","steps":[{"title":"Reload","command":"layer.reloadData","params":params}]});
    s.run("task.new", &task).unwrap();
    let task_call = Call::command("task.run", json!({"task":"Reload linked data"}));
    let approved = pending(&s, &scope, &task_call);
    assert!(s.run_scoped(scope.clone(), &task_call).is_err(), "a trusted task does not widen its assistant caller");
    s.run_permitted(scope, approved.allow(), &task_call).unwrap();
    let mut imported = task;
    imported["name"] = json!("Imported reload");
    imported["imported"] = json!(true);
    s.run("task.new", &imported).unwrap();
    let full = Scope::agent(AgentAccess::Full, false, "reload-imported-full", None, Arc::new(Live(AtomicBool::new(true))));
    let error = s.run_scoped(full, &Call::command("task.run", json!({"task":"Imported reload"}))).unwrap_err();
    assert_eq!(rustgis_data::error::ErrorCode::from_message(&error), Some(rustgis_data::error::ErrorCode::OperationNotPermitted));
    assert!(error.contains("which a task from a file can't do") && error.contains("make a new task with that step"), "{error}");

    plugin("policy-reload-edit", &["edit"]);
    let source = s.map().layer(id).unwrap().source.clone().unwrap();
    let error = forward(&mut s, "policy-reload-edit", "layer.reloadData", params.clone()).unwrap_err();
    assert!(error.contains("'files' permission"), "{error}");
    assert!(error.contains("[error.operation-not-permitted]"), "the guest retains the host refusal: {error}");
    assert!(s.map().layer(id).unwrap().source.as_ref().unwrap().same_opening(&source));
    plugin("policy-reload-files", &["edit", "files"]);
    forward(&mut s, "policy-reload-files", "layer.reloadData", params.clone()).unwrap();
    assert!(!s.map().layer(id).unwrap().source.as_ref().unwrap().same_opening(&source));
    let source = s.map().layer(id).unwrap().source.clone().unwrap();
    s.run("layer.reloadData", &params).unwrap();
    assert!(!s.map().layer(id).unwrap().source.as_ref().unwrap().same_opening(&source), "native User dispatch remains trusted");
    rustgis_plugins::unload("policy-reload-edit");
    rustgis_plugins::unload("policy-reload-files");
    std::fs::remove_file(path).unwrap();
}

/// Admission precedes preparation, and preparation itself cannot read a file before its worker.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_reload_preparation_requires_approval_before_file_work() {
    use crate::cmd::reads::{read_ahead, read_land};
    use crate::policy::AgentAccess;
    use rustgis_analysis::control::Control;
    let path = grid_fgb("policy-reload-preparation", 2);
    let bytes = std::fs::read(&path).unwrap();
    let mut s = Session::new(Project::default());
    let id = s.run("layer.addData", &json!({"path":path,"stream":true})).unwrap()["layer"].as_u64().unwrap() as u32;
    let params = json!({"layer":id});
    let source = s.map().layer(id).unwrap().source.clone().unwrap();
    let depth = s.undo_depth();
    std::fs::remove_file(&path).unwrap();
    let (scope, _) = assistant(14771);
    let error = s.with_scope(scope, |s| read_ahead(s, "layer.reloadData", &params)).unwrap().err().unwrap();
    assert!(error.contains("approval"), "{error}");
    let refused = Scope::agent(AgentAccess::Refuse, false, "reload-refused", None, Arc::new(Live(AtomicBool::new(true))));
    assert!(s.with_scope(refused, |s| read_ahead(s, "layer.reloadData", &params)).unwrap().is_err());
    assert!(s.map().layer(id).unwrap().source.as_ref().unwrap().same_opening(&source));
    assert_eq!(s.undo_depth(), depth);
    // An authorized picker can capture its work while the file is absent; only the worker
    // opens it, after publication below. An unapproved picker above cannot return any work.
    let ahead = read_ahead(&mut s, "layer.reloadData", &params).unwrap();
    assert!(ahead.reads());
    std::fs::write(&path, bytes).unwrap();
    read_land(&mut s, ahead.run(&Control::new()).unwrap()).unwrap();
    assert!(!s.map().layer(id).unwrap().source.as_ref().unwrap().same_opening(&source));
    std::fs::remove_file(path).unwrap();
}

/// A prepared reload retains its initiating scope and target through cancellation and delivery.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_reload_worker_keeps_its_owner_without_native_fallback() {
    use crate::cmd::reads::{read_ahead, read_land};
    use crate::policy::AgentAccess;
    use rustgis_analysis::control::Control;
    let path = grid_fgb("policy-reload-owner", 2);
    let mut s = Session::new(Project::default());
    let id = s.run("layer.addData", &json!({"path":path,"stream":true})).unwrap()["layer"].as_u64().unwrap() as u32;
    let other = s.run("layer.addData", &json!({"path":path,"stream":true})).unwrap()["layer"].as_u64().unwrap() as u32;
    let live = Arc::new(Live(AtomicBool::new(true)));
    let scope = Scope::agent(AgentAccess::Allow, false, "reload-owner", None, live.clone());
    let params = json!({"layer":id});
    let source = s.map().layer(id).unwrap().source.clone().unwrap();
    let depth = s.undo_depth();
    let ahead = s.with_scope(scope.clone(), |s| read_ahead(s, "layer.reloadData", &params)).unwrap().unwrap();
    live.0.store(false, Ordering::SeqCst);
    assert!(ahead.run(&Control::new()).err().unwrap().contains("revoked"), "revocation refuses worker entry");
    live.0.store(true, Ordering::SeqCst);
    let ahead = s.with_scope(scope.clone(), |s| read_ahead(s, "layer.reloadData", &params)).unwrap().unwrap();
    let control = Control::new();
    control.cancel();
    assert!(ahead.run(&control).err().unwrap().contains("cancelled"));
    let read = s.with_scope(scope.clone(), |s| read_ahead(s, "layer.reloadData", &params)).unwrap().unwrap().run(&Control::new()).unwrap();
    let (foreign, _) = assistant(14772);
    assert!(s.with_scope(foreign, |s| read_land(s, read)).unwrap().unwrap_err().contains("another caller"));
    let read = s.with_scope(scope.clone(), |s| read_ahead(s, "layer.reloadData", &params)).unwrap().unwrap().run(&Control::new()).unwrap();
    live.0.store(false, Ordering::SeqCst);
    assert!(read_land(&mut s, read).unwrap_err().contains("revoked"), "root delivery cannot replace the revoked owner");
    assert!(s.map().layer(id).unwrap().source.as_ref().unwrap().same_opening(&source));
    assert_eq!(s.undo_depth(), depth);
    live.0.store(true, Ordering::SeqCst);
    s.active_layer = Some(id);
    let ahead = s.with_scope(scope.clone(), |s| read_ahead(s, "layer.reloadData", &json!({}))).unwrap().unwrap();
    s.active_layer = Some(other);
    let other_source = s.map().layer(other).unwrap().source.clone().unwrap();
    let read = ahead.run(&Control::new()).unwrap();
    s.with_scope(scope, |s| read_land(s, read)).unwrap().unwrap();
    assert!(!s.map().layer(id).unwrap().source.as_ref().unwrap().same_opening(&source));
    assert!(s.map().layer(other).unwrap().source.as_ref().unwrap().same_opening(&other_source));
    assert_eq!(s.undo_depth(), depth + 1);
    std::fs::remove_file(path).unwrap();
}

/// Training chooses its raster and polygons before a model exists; approval must use that branch.
#[test]
fn permission_policy_training_classification_binds_its_actual_inputs() {
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName":"scene.tif","data":two_class_b64()})).unwrap();
    assert!(s.project.dl_models.is_empty());
    let (scope, _) = assistant(14610);
    let call = Call::script(&format!(
        "dl.classify {}\nmap.addTiles {}",
        json!({"layer":"scene","training":"Countries","classField":"name","model":"New classification","epochs":1}),
        json!({"url":"https://classification-review.invalid/{z}/{x}/{y}.png"})
    ));
    let approved = pending(&s, &scope, &call);
    s.run("layer.remove", &json!({"layer":"Countries"})).unwrap();
    let error = s.run_permitted(scope, approved.allow(), &call).unwrap_err();
    assert!(!error.is_empty());
    assert!(s.project.dl_models.is_empty(), "a changed training input is refused before fitting");
}

/// The save executor's trimmed names cannot turn an imported model into user-authored content.
#[test]
fn permission_policy_model_save_uses_the_executors_normalized_names() {
    let mut s = world();
    let graph = json!({"nodes":[
        {"id":"input","kind":"input","layer":"Cities"},
        {"id":"buffer","kind":"tool","tool":"buffer","params":{"distance":10}}
    ],"edges":[{"from":"input","fromPort":"out","to":"buffer","toPort":"input"}]});
    s.run("model.new", &json!({"name":"Imported","graph":graph,"imported":true})).unwrap();
    assert!(!s.item_trusted("model", "Imported"));
    let result = s.run("model.save", &json!({"name":" Imported ","graph":graph,"rename":"Renamed"})).unwrap();
    assert_eq!(result["model"], "Renamed");
    assert!(!s.item_trusted("model", "Renamed"), "normalizing an imported name cannot confer trust");
    let result = s.run("model.save", &json!({"name":" Fresh ","graph":graph,"rename":" Normalized "})).unwrap();
    assert_eq!(result["model"], "Normalized");
    assert!(s.item_trusted("model", "Normalized"), "fresh user content records the actual saved name");
}

/// #3299: a download an unreserved scope asks for at an implicit connection's address is checked
/// against the same storage account when it starts and when it continues, which run outside the
/// command's request context.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_unreserved_download_at_an_implicit_connection_completes() {
    use crate::render::rustgis_tiles::s3;
    if isolate_process_test("tests::permission_policy::permission_policy_unreserved_download_at_an_implicit_connection_completes") {
        return;
    }
    let mut s = world();
    s.leave_downloads = true;
    s3::connect(s3::Connection {
        name: "policy-implicit-download".into(),
        endpoint: None,
        region: "us-east-1".into(),
        buckets: vec!["policy-implicit-bucket".into()],
        credentials: Some(s3::Credentials {
            access_key_id: "POLICYIMPLICITKEY".into(),
            secret_access_key: "policy-implicit-secret".into(),
            session_token: None,
        }),
    })
    .unwrap();
    let call =
        Call::command("layer.addUrl", json!({"url": "https://policy-implicit-bucket.s3.amazonaws.com/roads.geojson"})).with_request("r");
    let (scope, _) = assistant(29901);
    let run = pending(&s, &scope, &call);
    let ran = s.run_permitted(scope, run.allow(), &call);
    let mut requests = s.take_url_requests();
    assert_eq!(requests.len(), 1, "the download was not asked for: {ran:?}");
    let request = requests.remove(0);
    let claim = s.download_started_for(&request).unwrap();
    s.download_continues(claim).unwrap();
    // The app starts the download later, under the request context the claim gives it: that
    // context stops implicit signing too.
    let still = s.download_still(claim).unwrap();
    let url = "https://policy-implicit-bucket.s3.amazonaws.com/roads.geojson";
    let started = crate::render::rustgis_tiles::cache::with_still(still, || {
        (rustgis_data::source::remote::requests_unsigned(), s3::prepare(url).map(|p| p.signed))
    });
    assert_eq!(started, (true, Ok(false)));
    assert!(s3::prepare(url).unwrap().signed, "outside it the connection signs");
    s3::disconnect("policy-implicit-download");
}

/// Equal display redactions do not confer consent for different raw addresses or defaults.
#[test]
fn permission_policy_consent_binds_raw_params_and_default_targets() {
    let mut s = world();
    #[cfg(not(target_arch = "wasm32"))]
    {
        s.leave_downloads = true;
    }
    let (scope, _) = assistant(1);
    let a = Call::command("layer.addUrl", json!({"url":"https://example.invalid/data.geojson?token=raw-one"})).with_request("r");
    let b = Call::command("layer.addUrl", json!({"url":"https://example.invalid/data.geojson?token=raw-two"})).with_request("r");
    let p = pending(&s, &scope, &a);
    assert!(!p.review().what.contains("raw-one"));
    assert!(s.run_permitted(scope.clone(), p.allow(), &b).unwrap_err().contains("changed"));
    assert!(s.take_url_requests().is_empty());
    let p = pending(&s, &scope, &a);
    s.active_layer = s.map().layer_by_name("Cities").map(|l| l.id);
    assert!(s.run_permitted(scope.clone(), p.allow(), &a).unwrap_err().contains("changed"));
    let p = pending(&s, &scope, &a);
    s.run_permitted(scope, p.allow(), &a).unwrap();
    assert_eq!(s.take_url_requests().len(), 1);
    let (scope, _) = assistant(127);
    let nested = Call::command(
        "layer.addUrl",
        json!({"url":"https://example.invalid/clean.csv?token=RGSYNTH_direct",
        "name":format!("message {}", json!({"script":format!("layer.addUrl {}", json!({"password":"RGSYNTH_nested","url":"https://example.invalid/x?token=RGSYNTH_url"}))}))}),
    );
    let shown = pending(&s, &scope, &nested);
    assert!(shown.review().what.contains("clean.csv"));
    assert!(!shown.review().what.contains("RGSYNTH_"));
    let long = Call::command("layer.addUrl", json!({"url":"https://example.invalid/clean.csv","name":"safe".repeat(1500)}));
    assert!(matches!(s.review(&scope, &long), Outcome::Refused(e) if e.contains("too long")));

    // A single-layer owner falls back to the active layer for a non-scalar selector.
    // Review diagram and manual-label operations against their actual effect in an asking script.
    let mut s = world();
    for name in ["Diagram A", "Diagram B"] {
        s.run(
            "layer.addDataText",
            &json!({"name":name,"fileName":"diagram.geojson","text":r#"{"type":"Feature","properties":{"n":1},"geometry":{"type":"Point","coordinates":[0,0]}}"#}),
        )
        .unwrap();
    }
    let (scope, _) = assistant(130);
    for selector in [json!({"layer":["Diagram A"]}), json!({"layer":"Diagram A"}), json!({})] {
        for name in ["Diagram A", "Diagram B"] {
            s.run("layer.diagram", &json!({"layer":name,"kind":"pie","fields":["n"],"size":8})).unwrap();
            let feature = s.map().layer_by_name(name).unwrap().dataset.features.first().unwrap().id;
            s.run("labels.move", &json!({"layer":name,"feature":feature,"to":[1,2]})).unwrap();
        }
        s.run("layer.select", &json!({"layer":"Diagram B"})).unwrap();
        let expected = if selector["layer"].is_string() { "Diagram A" } else { "Diagram B" };
        let other = if expected == "Diagram A" { "Diagram B" } else { "Diagram A" };
        let mut set = selector.clone();
        set["kind"] = json!("bar");
        set["fields"] = json!(["n"]);
        set["size"] = json!(12);
        let mut moved = selector.clone();
        moved["feature"] = json!(s.map().layer_by_name(expected).unwrap().dataset.features.first().unwrap().id);
        moved["to"] = json!([3, 4]);
        let call = Call::script(&format!(
            "layer.diagram {set}\nlayer.diagramInfo {selector}\nlayer.clearDiagram {selector}\nlabels.move {moved}\nlabels.resetMoved {selector}\nmap.addTiles {{\"url\":\"https://diagram.invalid/{{z}}/{{x}}/{{y}}.png\"}}"
        ));
        let p = pending(&s, &scope, &call);
        let details = p.review().details.clone();
        let defaults = p.review().defaults.clone();
        s.run_permitted(scope.clone(), p.allow(), &call).unwrap();
        assert!(s.map().layer_by_name(expected).unwrap().diagram.is_none(), "the executor clears its actual target");
        assert!(s.map().layer_by_name(other).unwrap().diagram.is_some(), "the other layer retains its diagram");
        assert!(s.map().layer_by_name(expected).unwrap().labels.default.moved.is_empty(), "the label owner clears its actual target");
        assert_eq!(s.map().layer_by_name(other).unwrap().labels.default.moved.len(), 1, "the other layer keeps its saved label move");
        let commands = ["layer.diagram", "layer.diagramInfo", "layer.clearDiagram", "labels.move", "labels.resetMoved"];
        if selector["layer"].is_string() {
            for id in commands {
                let detail = details.iter().find(|d| d.operation == id).unwrap();
                assert_eq!(
                    detail.targets,
                    [format!("{} / {expected}", s.map().name)],
                    "single-layer review target differs from execution: {id}"
                );
            }
        } else {
            // Defaults are named once in Starting selection, not repeated as explicit targets.
            assert_eq!(defaults, Some((Some(expected.to_string()), vec![expected.to_string()])));
            for detail in details.iter().filter(|d| commands.contains(&d.operation.as_str())) {
                assert_eq!(detail.targets, [format!("{} / {expected}", s.map().name)], "no contradictory target may appear for a default");
            }
        }
    }
    // A scalar name created or renamed by an earlier step remains a bound in-run target.
    for (first, params, name, named) in [
        (
            "layer.addDataText",
            json!({"name":"Fresh created","fileName":"fresh.geojson","text":r#"{"type":"Feature","properties":{"n":1},"geometry":{"type":"Point","coordinates":[0,0]}}"#}),
            "Fresh created",
            true,
        ),
        ("layer.rename", json!({"layer":"Diagram A","name":"Fresh renamed"}), "Fresh renamed", true),
        (
            "layer.addDataText",
            json!({"name":"Fresh default","fileName":"fresh.geojson","text":r#"{"type":"Feature","properties":{"n":1},"geometry":{"type":"Point","coordinates":[0,0]}}"#}),
            "Fresh default",
            false,
        ),
    ] {
        let selector = if named { json!({"layer":name}) } else { json!({}) };
        let mut diagram = selector.clone();
        diagram["kind"] = json!("pie");
        diagram["fields"] = json!(["n"]);
        diagram["size"] = json!(8);
        let mut moved = selector.clone();
        moved["feature"] = json!(0);
        moved["to"] = Value::Null;
        let call = Call::script(&format!(
            "{first} {params}\nlayer.diagram {diagram}\nlayer.diagramInfo {selector}\nlayer.clearDiagram {selector}\nlabels.move {moved}\nlabels.resetMoved {selector}\nmap.addTiles {{\"url\":\"https://diagram.invalid/{{z}}/{{x}}/{{y}}.png\"}}"
        ));
        let p = pending(&s, &scope, &call);
        s.run_permitted(scope.clone(), p.allow(), &call).unwrap();
        assert!(s.map().layer_by_name(name).unwrap().diagram.is_none(), "the in-run target is created, styled and cleared");
    }
    let unknown =
        Call::script("layer.diagramInfo {\"layer\":\"Never made\"}\nmap.addTiles {\"url\":\"https://diagram.invalid/{z}/{x}/{y}.png\"}");
    assert!(matches!(s.review(&scope, &unknown), Outcome::Refused(why) if why.contains("no earlier output")));
}

/// A displayed task is frozen by content, including its project-only edits; undo restores trust.
#[test]
fn permission_policy_task_content_and_trust_follow_undo() {
    let mut s = world();
    #[cfg(not(target_arch = "wasm32"))]
    {
        s.leave_downloads = true;
    }
    s.run("task.new", &json!({"name":"Reviewed", "steps":[{"title":"data", "command":"layer.addUrl", "params":{"url":"https://example.invalid/data.geojson"}}]})).unwrap();
    assert!(s.item_trusted("task", "Reviewed"));
    let (scope, _) = assistant(2);
    let call = Call::command("task.run", json!({"task":"Reviewed"}));
    let p = pending(&s, &scope, &call);
    s.run_scoped(scope.clone(), &Call::command("task.editStep", json!({"task":"Reviewed", "step":0, "title":"agent changed"}))).unwrap();
    assert!(!s.item_trusted("task", "Reviewed"));
    assert!(s.run_permitted(scope.clone(), p.allow(), &call).is_err());
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.item_trusted("task", "Reviewed"));
    let p = pending(&s, &scope, &call);
    s.run_permitted(scope, p.allow(), &call).unwrap();
    assert_eq!(s.take_url_requests().len(), 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(!s.item_trusted("task", "Reviewed"), "undo of creation removes its content record");
}

/// A drain counts revoked requests once while preserving a current owner's queued request.
#[test]
fn permission_policy_revoked_url_requests_report_one_counted_notice() {
    let mut s = world();
    #[cfg(not(target_arch = "wasm32"))]
    {
        s.leave_downloads = true;
    }
    let (revoked, live) = assistant(3401);
    let (current, _) = assistant(3402);
    for (scope, file) in [(&revoked, "revoked-first"), (&current, "current"), (&revoked, "revoked-second")] {
        let call = Call::command("layer.addUrl", json!({"url":format!("https://example.invalid/{file}.geojson")}));
        let p = pending(&s, scope, &call);
        s.run_permitted(scope.clone(), p.allow(), &call).unwrap();
    }
    live.0.store(false, Ordering::SeqCst);
    let mark = s.notice_mark();
    let requests = s.take_url_requests();
    assert_eq!(requests.len(), 1, "only the current owner's request survives");
    assert_eq!(requests[0].params()["url"], "https://example.invalid/current.geojson");
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1, "one notice for both revoked requests: {notices:?}");
    assert!(notices[0].error);
    assert_eq!(notices[0].text, "2 deferred URL requests were revoked before they started");
    let id = s.with_scope(current.clone(), |s| s.download_started_for(&requests[0])).unwrap().unwrap();
    assert!(s.download_continues(id).is_ok(), "the survivor retains its original owner");
    assert!(s.queued_authority().is_empty(), "revoked keys were retired and the survivor was claimed");
    let mark = s.notice_mark();
    assert!(s.take_url_requests().is_empty());
    assert!(s.notices_since(mark).is_empty(), "a repeated empty drain is quiet");

    let call = Call::command("layer.addUrl", json!({"url":"https://example.invalid/clean.geojson"}));
    let p = pending(&s, &current, &call);
    s.run_permitted(current, p.allow(), &call).unwrap();
    let mark = s.notice_mark();
    assert_eq!(s.take_url_requests().len(), 1);
    assert!(s.notices_since(mark).is_empty(), "a clean drain is quiet");
}

/// A request has one opaque claim, refuses a foreign completion, and revokes before sending.
#[test]
fn permission_policy_deferred_url_claim_keeps_owner_and_generation() {
    let mut s = world();
    #[cfg(not(target_arch = "wasm32"))]
    {
        s.leave_downloads = true;
    }
    let (scope, live) = assistant(3);
    let (foreign, _) = assistant(4);
    let url = "https://example.invalid/data.geojson?token=RGSYNTH_pending";
    let call = Call::command("layer.addUrl", json!({"url":url}));
    let p = pending(&s, &scope, &call);
    let reported = s.run_permitted(scope.clone(), p.allow(), &call).unwrap();
    let mark = s.notice_mark();
    assert!(s.with_scope(foreign.clone(), |s| s.take_url_requests()).unwrap().is_empty());
    assert!(s.notices_since(mark).is_empty(), "a foreign drain cannot retire the owner's queued request");
    let q = s.take_url_requests().pop().unwrap();
    assert_eq!(q.params()["url"], url, "opaque transport parameters retain the exact private address");
    assert!(!reported.to_string().contains("RGSYNTH_pending"), "the public pending response must omit credentials");
    let logged = s.log.entries().last().unwrap();
    assert_eq!(logged.command, "layer.addUrl");
    assert!(!serde_json::to_string(logged).unwrap().contains("RGSYNTH_pending"), "the session log must omit credentials");
    let id = s.download_started_for(&q).unwrap();
    assert!(s.download_started_for(&q).is_err());
    let still = s.download_still(id).unwrap();
    assert!(still());
    let error = s.run_scoped(foreign, &Call::command("layer.addDownload", json!({"id":id}))).unwrap_err();
    assert!(error.contains("another caller"), "{error}");
    assert!(s.download_continues(id).is_ok(), "foreign call does not consume the owner's result");
    live.0.store(false, Ordering::SeqCst);
    assert!(!still());
    assert!(s.download_continues(id).is_err());
    assert!(!still());
    let (scope, _) = assistant(5);
    let p = pending(&s, &scope, &call);
    s.run_permitted(scope, p.allow(), &call).unwrap();
    let q = s.take_url_requests().pop().unwrap();
    let id = s.download_started_for(&q).unwrap();
    let still = s.download_still(id).unwrap();
    s.run("project.new", &json!({"name":"Replacement"})).unwrap();
    assert!(!still());
    assert!(s.download_continues(id).is_err());
}

/// Native tools check revocation on actual worker entry and again before applying a result.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_native_tool_revocation_and_foreign_finish() {
    let mut s = world();
    #[cfg(not(target_arch = "wasm32"))]
    {
        s.leave_downloads = true;
    }
    let (scope, live) = assistant(6);
    let run = s
        .with_scope(scope.clone(), |s| crate::cmd::gp::tool_start(s, "buffer", &json!({"input":"Cities", "distance":10})))
        .unwrap()
        .unwrap();
    let id = run.id;
    live.0.store(false, Ordering::SeqCst);
    let before = s.map().layers.len();
    let done = run.run(&rustgis_analysis::control::Control::new());
    assert!(crate::cmd::gp::tool_complete(&mut s, id, done).is_err());
    assert_eq!(s.map().layers.len(), before);
    let (scope, _) = assistant(7);
    let run = s
        .with_scope(scope.clone(), |s| crate::cmd::gp::tool_start(s, "buffer", &json!({"input":"Cities", "distance":10})))
        .unwrap()
        .unwrap();
    let id = run.id;
    let (foreign, _) = assistant(8);
    assert!(
        s.with_scope(foreign.clone(), |s| crate::cmd::gp::plugin_complete(s, id, Err("foreign result".into())))
            .unwrap()
            .unwrap_err()
            .contains("another caller")
    );
    crate::cmd::gp::tool_complete(&mut s, id, run.run(&rustgis_analysis::control::Control::new())).unwrap();
    assert!(s.run_scoped(foreign, &Call::command("gp.finish", json!({"id":id}))).unwrap_err().contains("another caller"));
    s.with_scope(scope, |s| s.run("gp.finish", &json!({"id":id}))).unwrap().unwrap();
    assert_eq!(s.map().layers.len(), before + 1);
    assert!(s.finish_gp(id).is_err());
}

/// Presence is a registry invariant, not evidence that each classification is correct.
#[test]
fn permission_policy_metadata_presence_and_unreviewed_default() {
    for spec in crate::cmd::all() {
        assert!(!spec.effects.contains(crate::policy::Effect::Unreviewed), "{}", spec.id);
        assert!(spec.roles.is_some(), "{}", spec.id);
    }
    let mut s = world();
    #[cfg(not(target_arch = "wasm32"))]
    {
        s.leave_downloads = true;
    }
    s.registry.commands.push(crate::CommandSpec::new("test.unreviewed", "Unreviewed", "Test", |s, _| {
        s.map_mut().name = "Changed".into();
        Ok(Value::Null)
    }));
    let (scope, _) = assistant(9);
    let call = Call::command("test.unreviewed", Value::Null);
    assert!(matches!(s.review(&scope, &call), Outcome::Refused(_)));
    assert!(s.run_scoped(scope, &call).is_err());
    assert_ne!(s.map().name, "Changed");
    s.run("test.unreviewed", &Value::Null).unwrap();
    let (scope, _) = assistant(13);
    let before = s.map().name.clone();
    let huge = Call::script(&format!("layer.addData {}\n", json!({"path": temp_path("never read.gpkg")})).repeat(10_000));
    assert!(matches!(s.review(&scope, &huge), Outcome::Refused(e) if e.contains("too large")));
    assert_eq!(s.map().name, before);
}

/// Actual execution families retain additive reach and every plugin call asks separately.
#[test]
fn permission_policy_effects_and_real_plugin_approval() {
    #[cfg(not(target_arch = "wasm32"))]
    if isolate_process_test("tests::permission_policy::permission_policy_effects_and_real_plugin_approval") {
        return;
    }
    use crate::policy::{Effect, command_effects};
    let mut s = world();
    for id in ["layer.addSql", "cube.reduce", "cube.trend"] {
        let effects = command_effects(s.registry.get(id).unwrap(), &Value::Null);
        assert!(effects.contains(Effect::Files) && effects.contains(Effect::Network), "{id}: {effects:?}");
    }
    assert!(command_effects(s.registry.get("project.open").unwrap(), &Value::Null).contains(Effect::Replaces));
    assert!(command_effects(s.registry.get("notebook.run").unwrap(), &Value::Null).contains(Effect::Files));
    assert!(command_effects(s.registry.get("gp.run").unwrap(), &json!({"tool":"buffer"})).contains(Effect::Edits));
    let mut pkg = rustgis_plugins::Package::from_zip(&rustgis_plugins::testing::package("eng-policy-approval", &["edit"])).unwrap();
    pkg.manifest.tools.iter_mut().find(|t| t.id == "x").unwrap().name = "Permission selection".into();
    rustgis_plugins::load(pkg, "test").unwrap();
    let tool = "plugin:eng-policy-approval/x";
    let effects = command_effects(s.registry.get("gp.run").unwrap(), &json!({"tool":tool,"params":{"input":"Cities"}}));
    assert!(effects.contains(Effect::Edits) && effects.contains(Effect::Plugin));
    let (scope, _) = assistant(14);
    for name in [tool, "Permission selection"] {
        let call = Call::tool(name, json!({"input":"Cities"}));
        let p = pending(&s, &scope, &call);
        assert!(!p.review().remember);
        s.run_permitted(scope.clone(), p.allow(), &call).unwrap();
        assert_eq!(s.map().layer_by_name("Cities").unwrap().selection.len(), 2);
        assert!(!pending(&s, &scope, &call).review().remember);
    }
    rustgis_plugins::unload("eng-policy-approval");
}

/// The newly upstreamed native classification route carries its owner through work and `ran`.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_native_classification_keeps_scope_through_completion() {
    use crate::cmd::workflows::{raster_land, raster_start};
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName":"scene.tif", "data":two_class_b64()})).unwrap();
    let params = json!({"layer":"scene", "classes":3});
    let (scope, live) = assistant(10);
    let run = s.with_scope(scope, |s| raster_start(s, "raster.classify", &params)).unwrap().unwrap();
    live.0.store(false, Ordering::SeqCst);
    assert!(run.run(&rustgis_analysis::control::Control::new()).err().unwrap().contains("revoked"));
    let (scope, _) = assistant(11);
    let run = s.with_scope(scope.clone(), |s| raster_start(s, "raster.classify", &params)).unwrap().unwrap();
    let id = run.id;
    let made = run.run(&rustgis_analysis::control::Control::new()).unwrap();
    raster_land(&mut s, id, made).unwrap();
    let (foreign, _) = assistant(12);
    let finish = Call::command("raster.classify", json!({"ran":id}));
    assert!(s.run_scoped(foreign, &finish).unwrap_err().contains("another caller"));
    s.run_scoped(scope.clone(), &finish).unwrap();
    assert!(s.run_scoped(scope, &finish).is_err());
}

/// Background preparers reject non-object params before they can create a raster completion.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_native_raster_rejects_non_object_params_before_queuing() {
    use crate::cmd::workflows::{raster_start, runs_in_background};
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName":"scene.tif", "data":two_class_b64()})).unwrap();
    let source = s.map().layer_by_name("scene").unwrap().id;
    let commands = s.registry.commands.iter().filter(|c| runs_in_background(c.id).is_some()).map(|c| c.id).collect::<Vec<_>>();
    assert!(!commands.is_empty());
    for command in commands {
        s.run("layer.select", &json!({"layer":source})).unwrap();
        for params in [json!(7), json!([]), json!("defaults"), json!(false), Value::Null] {
            assert!(raster_start(&mut s, command, &params).is_err(), "{command}: {params}");
            assert!(s.work.raster_runs.is_empty(), "{command}: a rejected request queued no worker");
        }
    }
}

/// The new export worker cannot start after revocation or land in a replacement project;
/// native snapshots still report after the person switches maps.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_export_worker_keeps_its_initiating_owner() {
    use crate::cmd::exports::{export_land, export_start};
    use crate::policy::AgentAccess;
    use rustgis_analysis::control::Control;
    let mut s = world();
    let dir = std::env::temp_dir().join(format!("rustgis-export-owner-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = |name: &str| dir.join(name);
    let params = |name: &str| json!({"layer":"Cities", "path":path(name)});
    let (assistant, _) = assistant(129);
    assert!(s.with_scope(assistant, |s| export_start(s, "share.exportLayer", &params("unapproved.geojson"))).unwrap().is_err());
    let live = Arc::new(Live(AtomicBool::new(true)));
    let scope = Scope::agent(AgentAccess::Allow, false, "export-owner", None, live.clone());
    let run = s.with_scope(scope.clone(), |s| export_start(s, "share.exportLayer", &params("revoked.geojson"))).unwrap().unwrap();
    live.0.store(false, Ordering::SeqCst);
    assert!(std::thread::spawn(move || run.run(&Control::new())).join().unwrap().is_err());
    assert!(!path("revoked.geojson").exists());
    live.0.store(true, Ordering::SeqCst);
    let run = s.with_scope(scope, |s| export_start(s, "share.exportLayer", &params("completed.geojson"))).unwrap().unwrap();
    let started = run.started();
    let wrote = run.run(&Control::new());
    assert!(wrote.is_ok(), "the worker committed its file: {:?}", wrote.as_ref().err());
    s.run("project.new", &Value::Null).unwrap();
    let replacement = serde_json::to_value(&s.project).unwrap();
    let mark = s.notice_mark();
    let error = export_land(&mut s, started, wrote).unwrap_err();
    assert!(error.contains("replaced project"));
    assert!(error.contains(&path("completed.geojson").display().to_string()), "the completed file is reported: {error}");
    let errors: Vec<_> = s.notices_since(mark).iter().filter(|n| n.error).map(|n| n.text.as_str()).collect();
    assert_eq!(errors, [error.as_str()], "the completed file and delivery refusal are reported once");
    assert_eq!(serde_json::to_value(&s.project).unwrap(), replacement, "delivery leaves the replacement project alone");
    assert!(path("completed.geojson").exists(), "a completed write is not undone");
    // Drawn exports can also carry a failed write as an owned result: only a committed file
    // may be reported when delivery is refused, and neither case may run its finalizer.
    for committed in [false, true] {
        let output = if committed { path("completed.png") } else { path("missing").join("not-written.png") };
        let run = export_start(&mut s, "share.exportMap", &json!({"path":output,"width":64,"height":48})).unwrap();
        let started = run.started();
        let wrote = run.run(&Control::new());
        assert!(wrote.is_ok(), "drawing delivers its write outcome: {:?}", wrote.as_ref().err());
        assert_eq!(output.exists(), committed);
        s.run("project.new", &Value::Null).unwrap();
        let replacement = serde_json::to_value(&s.project).unwrap();
        let mark = s.notice_mark();
        let error = export_land(&mut s, started, wrote).unwrap_err();
        assert!(error.contains("replaced project"), "{error}");
        assert_eq!(error.contains("Exported "), committed, "{error}");
        if committed {
            assert!(error.contains(&output.display().to_string()), "the committed drawing is reported: {error}");
        }
        let (losses, said): (Vec<_>, Vec<_>) = s.notices_since(mark).iter().partition(|notice| notice.loss().is_some());
        let said: Vec<_> = said.iter().map(|notice| (notice.error, notice.text.as_str())).collect();
        assert_eq!(said, [(true, error.as_str())], "only the refusal is delivered; its finalizer stays blocked");
        // The committed file's loss, which the error lists, is said with its code too.
        let codes: Vec<_> = losses.iter().filter_map(|notice| notice.loss()).collect();
        let lost: &[_] = if committed { &[rustgis_data::loss::LossCode::DroppedViewExtent] } else { &[] };
        assert_eq!(codes, lost, "{losses:?}");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), replacement);
    }
    s.run("project.sample", &Value::Null).unwrap();
    let run = export_start(&mut s, "share.exportLayer", &params("native.geojson")).unwrap();
    let started = run.started();
    s.run("map.new", &json!({"name":"Other"})).unwrap();
    let wrote = run.run(&Control::new());
    let count = s.map().layers.len();
    assert_eq!(export_land(&mut s, started, wrote).unwrap()["path"], json!(path("native.geojson")));
    assert_eq!(s.map().layers.len(), count);
    // A completion cannot borrow another invocation's command/log envelope.
    s.run("map.activate", &json!({"name":s.project.maps[0].name.clone()})).unwrap();
    let a = export_start(&mut s, "share.exportLayer", &params("owner-a.geojson")).unwrap();
    let b = export_start(&mut s, "share.exportLayer", &params("owner-b.geojson")).unwrap();
    assert!(export_land(&mut s, b.started(), a.run(&Control::new())).unwrap_err().contains("another run"));
    // A committed publish still reports its format changes when its owner is revoked before delivery.
    let shp = path("published.shp");
    s.run("share.exportLayer", &json!({"layer":"Cities", "path":shp})).unwrap();
    let id = s.run("layer.addData", &json!({"path":shp, "name":"published"})).unwrap()["layer"].as_u64().unwrap() as u32;
    let long_name = "x".repeat(200);
    s.run("edit.setValue", &json!({"layer":id,"row":0,"field":"name","value":long_name})).unwrap();
    let synced = s.map().layer(id).unwrap().synced.clone();
    live.0.store(true, Ordering::SeqCst);
    let scope = Scope::agent(AgentAccess::Allow, false, "publish-owner", None, live.clone());
    let run = s.with_scope(scope, |s| export_start(s, "source.publish", &json!({"layer":id}))).unwrap().unwrap();
    let started = run.started();
    let wrote = run.run(&Control::new());
    let notes = wrote.as_ref().unwrap().notes.clone();
    assert!(!notes.is_empty(), "the widened text column has a notice");
    live.0.store(false, Ordering::SeqCst);
    let mark = s.notice_mark();
    let error = export_land(&mut s, started, wrote).unwrap_err();
    assert!(error.contains("Published ") && error.contains("record wasn't updated"), "{error}");
    for note in notes {
        assert!(s.notices_since(mark).iter().any(|n| n.text.contains(&note.text)), "missing {note:?}: {error}");
    }
    assert_eq!(s.map().layer(id).unwrap().synced, synced, "the revoked finalizer must not update the layer");
    let (disk, _) = rustgis_data::io::read_path(&shp).unwrap();
    let name = disk.field_index("name").unwrap();
    assert_eq!(disk.features.first().unwrap().attrs[name], rustgis_data::Value::Text(long_name));
    std::fs::remove_dir_all(dir).unwrap();
}

/// The delayed UI token inherits a scoped caller and cannot escape a handler's transaction.
#[test]
fn permission_policy_prepared_plugin_keeps_scope_and_pre_handler_boundary() {
    use crate::policy::AgentAccess;
    let mut s = world();
    plugin("eng-prepared-owner", &["edit"]);
    let id = "plugin:eng-prepared-owner/f";
    let params = json!({"op":"map.rename", "params":{"name":"Queued"}});
    let before = s.map().name.clone();
    let live = Arc::new(Live(AtomicBool::new(true)));
    let scope = Scope::agent(AgentAccess::Allow, false, "prepared-owner", None, live.clone());
    let prepared = s.with_scope(scope, |s| s.prepare_command(id, &params)).unwrap().unwrap();
    live.0.store(false, Ordering::SeqCst);
    assert!(s.run_prepared(prepared).unwrap_err().contains("revoked"));
    assert!(!s.leave_downloads, "a refused prepared command restores the caller's download mode");
    assert_eq!(s.map().name, before);
    let mut preparation_error = None;
    let transaction = s.guarded("Transaction", true, |s| {
        preparation_error = s.prepare_command(id, &params).err();
        Err("a later transaction failure".into())
    });
    assert_eq!(transaction.unwrap_err(), "a later transaction failure");
    assert!(preparation_error.as_deref().is_some_and(|e| e.contains("before handler")), "{preparation_error:?}");
    assert_eq!(s.map().name, before);
    rustgis_plugins::unload("eng-prepared-owner");
}

/// Public creation returns a numeric notebook handle; trust follows its exact content and undo.
#[test]
fn permission_policy_notebook_creator_edit_and_import_provenance() {
    let mut s = world();
    let made = s.run("notebook.new", &json!({"name":"Local"})).unwrap();
    assert!(made["notebook"].is_number());
    assert!(s.item_trusted("notebook", "Local"));
    s.run("notebook.editCell", &json!({"notebook":"Local","cell":1,"source":"map.rename {\"name\":\"Notebook map\"}"})).unwrap();
    assert!(s.item_trusted("notebook", "Local"));
    let (scope, _) = assistant(101);
    let call = Call::command("notebook.run", json!({"notebook":"Local","cell":1}));
    let p = pending(&s, &scope, &call);
    s.run_permitted(scope.clone(), p.allow(), &call).unwrap();
    assert_eq!(s.map().name, "Notebook map");
    plugin("policy-notebook", &["edit", "files"]);
    forward(
        &mut s,
        "policy-notebook",
        "notebook.editCell",
        json!({"notebook":"Local","cell":1,"source":"map.rename {\"name\":\"plugin edit\"}"}),
    )
    .unwrap();
    assert!(!s.item_trusted("notebook", "Local"));
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.item_trusted("notebook", "Local"));
    let text = json!({"name":"Imported","cells":[{"kind":"code","source":"map.zoomFull {}"}]}).to_string();
    s.run("notebook.open", &json!({"text":text})).unwrap();
    s.run("notebook.editCell", &json!({"notebook":"Imported","cell":0,"source":"map.zoomIn {}"})).unwrap();
    assert!(!s.item_trusted("notebook", "Imported"));
    rustgis_plugins::unload("policy-notebook");
}

/// Plans accept their own new outputs/renames while refusing unknown producers and stale cards.
#[test]
fn permission_policy_ordered_outputs_rename_and_default_cursor() {
    let mut s = world();
    let (scope, _) = assistant(102);
    s.run(
        "task.new",
        &json!({"name":"Make then use","steps":[
            {"title":"Step","command":"gp.run","params":{"tool":"buffer","params":{"input":"Cities","distance":10,"output":"Fresh"}}},
            {"title":"Step","command":"layer.rename","params":{"layer":"Fresh","name":"Renamed"}},
            {"title":"Step","command":"layer.visibility","params":{"visible":false}}
        ]}),
    )
    .unwrap();
    let call = Call::command("task.run", json!({"task":"Make then use"}));
    let p = pending(&s, &scope, &call);
    s.run_permitted(scope.clone(), p.allow(), &call).unwrap();
    assert!(!s.map().layer_by_name("Renamed").unwrap().visible);
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.map().layer_by_name("Renamed").is_none());
    s.run(
        "layer.addDataText",
        &json!({"name":"Numeric","fileName":"Numeric.geojson","text":json!({"type":"FeatureCollection","features":[
        {"type":"Feature","properties":{"v":2},"geometry":{"type":"Point","coordinates":[0,0]}},
        {"type":"Feature","properties":{"v":4},"geometry":{"type":"Point","coordinates":[1,1]}}
    ]}).to_string()}),
    )
    .unwrap();
    let origin = s.map().name.clone();
    // gp.run retains its existing nonempty-map enabled check; the input below is still
    // the produced project-global table, with no same-named layer in this destination.
    s.run("map.duplicate", &json!({"name":"Table destination"})).unwrap();
    s.run("map.activate", &json!({"name":origin})).unwrap();
    s.run("task.new", &json!({"name":"Produce table then use","steps":[
        {"title":"Statistics","command":"gp.run","params":{"tool":"summaryStatistics","params":{"input":"Numeric","field":"v","output":"Numeric_Statistics"}}},
        {"title":"Switch","command":"map.activate","params":{"name":"Table destination"}},
        {"title":"Use global table","command":"gp.run","params":{"tool":"summaryStatistics","params":{"input":"Numeric_Statistics","field":"FREQUENCY","output":"Numeric_Statistics_Statistics"}}}
    ]})).unwrap();
    let table_call = Call::command("task.run", json!({"task":"Produce table then use"}));
    let approved = pending(&s, &scope, &table_call);
    s.run_permitted(scope.clone(), approved.allow(), &table_call).unwrap();
    assert!(s.project.tables.iter().any(|t| t.dataset.name == "Numeric_Statistics_Statistics"));
    assert!(s.map().layer_by_name("Numeric_Statistics").is_none());
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.map().name, origin);
    assert!(!s.project.tables.iter().any(|t| t.dataset.name == "Numeric_Statistics"));
    let missing = Call::script("layer.rename {\"layer\":\"Absent\",\"name\":\"No\"}\nlayer.addData {\"path\":\"never.gpkg\"}");
    assert!(matches!(s.review(&scope, &missing), Outcome::Refused(_)));
    s.run("layer.select", &json!({"layer":"Cities"})).unwrap();
    s.run(
        "task.new",
        &json!({"name":"Rename existing","steps":[
            {"title":"Step","command":"layer.rename","params":{"layer":"Cities","name":"Same id"}},
            {"title":"Step","command":"layer.visibility","params":{"visible":false}}
        ]}),
    )
    .unwrap();
    let call = Call::command("task.run", json!({"task":"Rename existing"}));
    let p = pending(&s, &scope, &call);
    s.run_permitted(scope.clone(), p.allow(), &call).unwrap();
    assert!(!s.map().layer_by_name("Same id").unwrap().visible);
    s.run("edit.undo", &Value::Null).unwrap();
    s.run(
        "task.new",
        &json!({"name":"Remove default","steps":[
            {"title":"Step","command":"layer.remove","params":{"layer":"Cities"}},
            {"title":"Step","command":"layer.visibility","params":{"visible":false}}
        ]}),
    )
    .unwrap();
    let call = Call::command("task.run", json!({"task":"Remove default"}));
    let p = pending(&s, &scope, &call);
    assert!(s.run_permitted(scope, p.allow(), &call).is_err());
    assert!(s.map().layer_by_name("Cities").is_some(), "transaction rolls back the removal");
    // Layer ids are per-map: activation resolves later defaults on the destination, while a
    // changed destination before approval use never inherits a same-numbered source layer.
    let original = s.map().name.clone();
    let original_map = s.map().instance_id();
    let shared_id = s.map().layers.first().unwrap().id;
    s.run("map.duplicate", &json!({"name":"Destination"})).unwrap();
    let destination = s.map().instance_id();
    assert_ne!(original_map, destination);
    assert_eq!(s.map().layers.first().unwrap().id, shared_id);
    s.run("map.activate", &json!({"name":original})).unwrap();
    s.run(
        "task.new",
        &json!({"name":"Activate then edit","steps":[
            {"title":"Step","command":"map.activate","params":{"name":"Destination"}},
            {"title":"Step","command":"layer.visibility","params":{"visible":false}}
        ]}),
    )
    .unwrap();
    let call = Call::command("task.run", json!({"task":"Activate then edit"}));
    let (scope, _) = assistant(122);
    let p = pending(&s, &scope, &call);
    s.run_permitted(scope.clone(), p.allow(), &call).unwrap();
    assert_eq!(s.map().instance_id(), destination);
    assert!(!s.map().layer(shared_id).unwrap().visible);
    assert!(s.project.maps.iter().find(|m| m.instance_id() == original_map).unwrap().layer(shared_id).unwrap().visible);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.map().instance_id(), original_map);
    let p = pending(&s, &scope, &call);
    let dest = s.project.maps.iter_mut().find(|m| m.instance_id() == destination).unwrap();
    dest.layer_mut(shared_id).unwrap().renew_instance_id();
    assert!(s.run_permitted(scope, p.allow(), &call).unwrap_err().contains("changed"));
    assert_eq!(s.map().instance_id(), original_map);
    // Renaming keeps default identities, but later named-map choices cannot use the old namespace.
    // The executor makes an existing destination name unique; planning must not bind that old map.
    for renamed in ["Approved renamed", "Destination"] {
        let names = s.project.maps.iter().map(|m| m.name.clone()).collect::<Vec<_>>();
        let call = Call::script(&format!(
            "map.rename {}\nmap.activate {}\nshare.exportMap {{}}",
            json!({"name":renamed}),
            json!({"name":original})
        ));
        let (scope, _) = assistant(128);
        assert!(matches!(s.review(&scope, &call), Outcome::Refused(why) if why.contains("namespace")));
        assert_eq!(s.project.maps.iter().map(|m| m.name.clone()).collect::<Vec<_>>(), names);
    }
    // Planning streamed reach must use the borrowed destination, not the initial in-memory map.
    let mut source = rustgis_map::source::SourceLayer::default();
    source.path = Some("https://example.invalid/destination.fgb".into());
    let dest = s.project.maps.iter_mut().find(|m| m.instance_id() == destination).unwrap();
    let city = dest.layer_by_name("Cities").unwrap().id;
    dest.layer_mut(city).unwrap().source = Some(source);
    s.run(
        "task.new",
        &json!({"name":"Destination stream","steps":[
            {"title":"Activate","command":"map.activate","params":{"name":"Destination"}},
            {"title":"Buffer","command":"gp.run","params":{"tool":"buffer","params":{"input":"Cities","distance":10}}}
        ]}),
    )
    .unwrap();
    let (scope, live) = assistant(126);
    let streamed = Call::command("task.run", json!({"task":"Destination stream"}));
    let approved = pending(&s, &scope, &streamed);
    assert!(approved.review().steps.iter().any(|line| line.starts_with("buffer ")), "the destination's streamed tool is an external step");
    live.0.store(false, Ordering::SeqCst);
    assert!(s.run_permitted(scope, approved.allow(), &streamed).is_err());
    assert_eq!(s.map().instance_id(), original_map);
}

/// External dataset/sheet names are frozen with their origin without opening it for review.
#[test]
fn permission_policy_external_selectors_and_dataset_precedence() {
    let mut s = world();
    let (scope, _) = assistant(103);
    for (id, origin) in [("layer.addData", "path"), ("layer.addDatabase", "database"), ("info.fileColumns", "path")] {
        for name in ["absent dataset", ""] {
            let call = Call::command(id, json!({origin: temp_path("never-opened.gpkg"),"layer":name}));
            assert!(pending(&s, &scope, &call).review().why.contains("files"));
        }
    }
    let ds = s.map().layer_by_name("Cities").unwrap().dataset.clone();
    let table = s.project.add_table(ds);
    s.run("task.new", &json!({"name":"Colliding table","steps":[{"title":"Step","command":"gp.run","params":{"tool":"buffer","params":{"input":"Cities","distance":10}}}]})).unwrap();
    let call = Call::command("task.run", json!({"task":"Colliding table"}));
    let p = pending(&s, &scope, &call);
    s.project.tables.iter_mut().find(|t| t.id == table).unwrap().dataset.source = Some("changed unrelated table".into());
    // Replanning conservatively notices project changes, but the tool's actual target is the layer.
    let p2 = pending(&s, &scope, &call);
    assert_eq!(p.review().what, p2.review().what);
    s.run_permitted(scope, p2.allow(), &call).unwrap();
    assert!(s.map().layers.len() > 3);
}

/// A same-public-URL account replacement invalidates a held card and its owned send predicate.
#[test]
fn permission_policy_exact_runtime_account_rotation() {
    // Account stores are process-wide: isolate mutation from every parallel plan reader.
    #[cfg(not(target_arch = "wasm32"))]
    if std::env::var_os("RUSTGIS_POLICY_ACCOUNT_CHILD").is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::permission_policy::permission_policy_exact_runtime_account_rotation", "--nocapture"])
            .env("RUSTGIS_POLICY_ACCOUNT_CHILD", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return;
    }

    use crate::render::rustgis_tiles::earthdata;
    let mut s = world();
    #[cfg(not(target_arch = "wasm32"))]
    {
        s.leave_downloads = true;
    }
    let (scope, _) = assistant(104);
    earthdata::set_token(Some("synthetic-policy-first")).unwrap();
    let call = Call::command("layer.addUrl", json!({"url":"https://example.invalid/unchanged.geojson"}));
    let p = pending(&s, &scope, &call);
    earthdata::set_token(Some("synthetic-policy-second")).unwrap();
    assert!(s.run_permitted(scope.clone(), p.allow(), &call).unwrap_err().contains("changed"));
    let p = pending(&s, &scope, &call);
    s.run_permitted(scope, p.allow(), &call).unwrap();
    let request = s.take_url_requests().pop().unwrap();
    let id = s.download_started_for(&request).unwrap();
    let still = s.download_still(id).unwrap();
    assert!(still());
    earthdata::set_token(Some("synthetic-policy-third")).unwrap();
    assert!(!still());
    assert!(s.download_continues(id).is_err());
    earthdata::set_token(None).unwrap();
    use crate::render::rustgis_tiles::arcgis_auth;
    let url = "https://policy-identity.invalid/server/rest/services/Data/FeatureServer/0";
    let root = arcgis_auth::add_token(url, "synthetic-policy-server-first").unwrap();
    let (scope, _) = assistant(125);
    let call = Call::command("layer.addUrl", json!({"url":url}));
    let p = pending(&s, &scope, &call);
    arcgis_auth::add_token(url, "synthetic-policy-server-second").unwrap();
    assert!(s.run_permitted(scope, p.allow(), &call).unwrap_err().contains("changed"));
    arcgis_auth::sign_out(Some(root.trim_end_matches('/')));
}

/// A remembered Earthdata token read before a node binds keeps it current; read after, it cancels
/// with a message that says why; a login or replacement keeps the ordinary message. The command
/// line and Python read it for a command that names a data host, so that command is not cancelled.
#[test]
fn permission_policy_remembered_earthdata_token_read_mid_run() {
    // The token and its store are process-wide: isolate them from every parallel plan reader.
    #[cfg(not(target_arch = "wasm32"))]
    if std::env::var_os("RUSTGIS_POLICY_REMEMBERED_CHILD").is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::permission_policy::permission_policy_remembered_earthdata_token_read_mid_run", "--nocapture"])
            .env("RUSTGIS_POLICY_REMEMBERED_CHILD", "1")
            // `opt_in` reads saved preferences: none, from a folder that doesn't exist.
            .env("RUSTGIS_CONFIG_DIR", std::env::temp_dir().join(format!("rustgis-policy-remembered-{}", std::process::id())))
            .output()
            .unwrap();
        assert!(output.status.success(), "{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return;
    }

    use crate::render::rustgis_tiles::earthdata;
    use rustgis_data::secrets::{MemorySecrets, Secret, SecretStore};
    // A new run of the app with a token remembered, not yet read.
    let relaunch = || {
        let store = Arc::new(MemorySecrets::new());
        store.save(earthdata::ACCOUNT, &Secret::new("synthetic-remembered")).unwrap();
        earthdata::set_token(None).unwrap();
        earthdata::set_secret_store(Some(store));
    };
    // Starts a command that sends (a download), as the app does after the plan binds its accounts.
    let start = |s: &mut Session, n: u64| {
        let (scope, _) = assistant(n);
        let call = Call::command("layer.addUrl", json!({"url":"https://example.invalid/remembered.geojson"}));
        let p = pending(s, &scope, &call);
        s.run_permitted(scope, p.allow(), &call).unwrap();
        let request = s.take_url_requests().pop().unwrap();
        let id = s.download_started_for(&request).unwrap();
        (id, s.download_still(id).unwrap())
    };
    let mut s = world();
    #[cfg(not(target_arch = "wasm32"))]
    {
        s.leave_downloads = true;
    }

    // Read at startup, before the node binds: nothing changes mid-run.
    relaunch();
    assert_eq!(earthdata::restore(), earthdata::Restored::Token);
    let (id, still) = start(&mut s, 1601);
    assert_eq!(earthdata::restore(), earthdata::Restored::Nothing);
    assert!(still() && s.download_continues(id).is_ok());

    // Read while the command runs: cancelled, and told why.
    relaunch();
    let (id, still) = start(&mut s, 1602);
    assert_eq!(earthdata::restore(), earthdata::Restored::Token);
    assert!(!still());
    let said = s.download_continues(id).unwrap_err();
    assert!(said.contains("remembered on this computer was read while this command ran") && !said.contains("synthetic"), "{said}");

    // A login or replacement instead of that read, or after it, is the ordinary change.
    let changes: [&dyn Fn(); 2] =
        [&|| drop(earthdata::login("synthetic-typed", false)), &|| earthdata::set_token(Some("synthetic-typed")).unwrap()];
    for (n, change) in changes.into_iter().enumerate() {
        relaunch();
        let (id, still) = start(&mut s, 1610 + n as u64);
        change();
        assert!(!still());
        let said = s.download_continues(id).unwrap_err();
        assert!(said.contains("account changed") && !said.contains("remembered"), "{said}");
    }
    relaunch();
    let (id, _) = start(&mut s, 1620);
    earthdata::restore();
    earthdata::set_token(Some("synthetic-typed")).unwrap();
    let said = s.download_continues(id).unwrap_err();
    assert!(said.contains("account changed") && !said.contains("remembered"), "{said}");

    // Run as the command line and Python run a command.
    let run = |s: &mut Session, url: &str| {
        s.run("layer.addUrl", &json!({ "url": url })).unwrap();
        let request = s.take_url_requests().pop().unwrap();
        let id = s.download_started_for(&request).unwrap();
        (id, s.download_still(id).unwrap())
    };
    let data_host = "https://data.ornldaac.earthdata.nasa.gov/remembered.geojson";
    // Without the opt-in (the app, which reads it off the frame) a command doesn't read the token.
    relaunch();
    run(&mut s, data_host);
    assert!(!earthdata::has_token());

    // Opting in to saved secrets reads nothing, and neither does a command naming no data host.
    // One that names a data host reads the token first, binds it and is not cancelled.
    let store = MemorySecrets::new();
    store.save(earthdata::ACCOUNT, &Secret::new("synthetic-remembered")).unwrap();
    earthdata::set_token(None).unwrap();
    crate::prefs::opt_in(&mut s, store, |_| {});
    assert!(!earthdata::has_token());
    run(&mut s, "https://example.invalid/remembered.geojson");
    assert!(!earthdata::has_token());
    let (id, still) = run(&mut s, data_host);
    assert!(earthdata::has_token());
    assert_eq!(earthdata::restore(), earthdata::Restored::Nothing);
    assert!(still() && s.download_continues(id).is_ok());
    earthdata::set_secret_store(None);
    earthdata::set_token(None).unwrap();
}

/// Foreign in-place completions cannot borrow/consume ownership; omitted options retain defaults.
#[test]
fn permission_policy_download_refinements_rollback_and_abandonment() {
    let mut s = world();
    #[cfg(not(target_arch = "wasm32"))]
    {
        s.leave_downloads = true;
    }
    let (scope, _) = assistant(105);
    let (foreign, _) = assistant(106);
    let call = Call::command(
        "layer.addUrl",
        json!({"url":"https://example.invalid/data.csv","name":"Frozen","x":"east","y":"north","zoom":false}),
    );
    let p = pending(&s, &scope, &call);
    s.run_permitted(scope.clone(), p.allow(), &call).unwrap();
    let q = s.take_url_requests().pop().unwrap();
    let id = s.download_started_for(&q).unwrap();
    let parameters = q.params().clone();
    assert!(s.with_scope(foreign, |s| s.add_in_place_for(id, &parameters)).unwrap().unwrap_err().contains("another caller"));
    assert!(s.download_still(id).unwrap()());
    assert!(s.download_landed(id, b"east,north\n1,2\n".to_vec()));
    s.complete_download(id, &json!({"id":id})).unwrap();
    assert_eq!(s.map().layer_by_name("Frozen").unwrap().dataset.features.len(), 1);
    assert!(s.complete_download(id, &json!({"id":id})).is_err());
    assert!(s.run("layer.addUrl", &json!({"url":"https://example.invalid/project.json","geolibreProject":true})).is_err());
    // Nor how an ArcGIS service draws a layer, which only the app reads (#2080).
    let drawing = json!({"url":"https://example.invalid/MapServer/0/query","service":true,"drawingInfo":{"renderer":{"type":"simple"}}});
    assert!(s.request_url(&drawing).unwrap_err().contains("drawingInfo is internal"));
    for i in 0..32 {
        let failed = format!("layer.addUrl {{\"url\":\"https://example.invalid/rollback-{i}.csv\"}}\nmissing.command {{}}");
        assert!(s.run("script.run", &json!({"script":failed})).is_err());
        assert!(s.take_url_requests().is_empty());
    }
    s.request_url(&json!({"url":"https://example.invalid/earlier.csv"})).unwrap();
    let earlier = s.take_url_requests().pop().unwrap();
    let mut taken = None;
    assert!(
        s.guarded("Retained failed request", false, |s| {
            s.request_url(&json!({"url":"https://example.invalid/failed-retained.csv"}))?;
            taken = s.take_url_requests().pop();
            Err("fail after the owner took the request".into())
        })
        .is_err()
    );
    assert!(s.download_started_for(&taken.unwrap()).is_err());
    let id = s.download_started_for(&earlier).unwrap();
    assert!(s.download_continues(id).is_ok());
    s.download_failed(id);
    let mut held = Vec::new();
    for i in 0..crate::MAX_URL_REQUESTS {
        s.request_url(&json!({"url":format!("https://example.invalid/held-{i}.csv")})).unwrap();
        held.extend(s.take_url_requests());
    }
    assert!(s.request_url(&json!({"url":"https://example.invalid/over.csv"})).is_err());
    drop(held);
    s.request_url(&json!({"url":"https://example.invalid/fresh.csv"})).unwrap();
    assert_eq!(s.take_url_requests().len(), 1);
}

/// Async apply retains its initiating actor so only that agent can undo the new step.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_async_actor_and_streamed_preparation() {
    use crate::policy::AgentAccess;
    let mut s = world();
    let live = Arc::new(Live(AtomicBool::new(true)));
    let scope = Scope::agent(AgentAccess::Allow, true, "actor-run", Some("rightful".into()), live);
    let run = s
        .with_scope(scope.clone(), |s| crate::cmd::gp::tool_start(s, "buffer", &json!({"input":"Cities","distance":10})))
        .unwrap()
        .unwrap();
    let id = run.id;
    crate::cmd::gp::tool_complete(&mut s, id, run.run(&rustgis_analysis::control::Control::new())).unwrap();
    s.finish_gp(id).unwrap();
    assert_eq!(s.undo_actor(), Some(Some("rightful")));
    assert_eq!(s.actor, None);
    let foreign = Scope::agent(AgentAccess::Allow, true, "foreign", Some("foreign".into()), Arc::new(Live(AtomicBool::new(true))));
    let error = s.run_scoped(foreign, &Call::command("edit.undo", Value::Null)).unwrap_err();
    assert_eq!(rustgis_data::error::ErrorCode::from_message(&error), Some(rustgis_data::error::ErrorCode::OperationNotPermitted));
    assert!(error.contains("another agent's step") && error.contains("only its own top step"), "{error}");
    s.run_scoped(scope, &Call::command("edit.undo", Value::Null)).unwrap();
    assert_eq!(s.actor, None);
}

/// Revoking a project open while its assigned point cloud is reopening ends the headless wait.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_revoked_point_cloud_reopen_returns_promptly() {
    use base64::Engine;
    use std::{
        sync::{Mutex, mpsc},
        time::Duration,
    };

    struct HeldOpen {
        live: AtomicBool,
        entered: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl Revocation for HeldOpen {
        fn allows(&self, _: Effects) -> bool {
            if std::thread::current().name() == Some("rustgis-source-open") {
                self.entered.send(()).unwrap();
                let _ = self.release.lock().unwrap().recv();
            }
            self.live.load(Ordering::SeqCst)
        }
    }

    let bytes = las_bytes(&[(10.0, 50.0, 300.0, 2)]);
    let mut saved = Session::new(Project::new("Survey"));
    saved
        .run(
            "layer.addDataBytes",
            &json!({
                "fileName": "survey.las",
                "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                "crs": "EPSG:4326",
            }),
        )
        .unwrap();
    let text = serde_json::to_string(&saved.project).unwrap();
    let (entered, opening) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let live = Arc::new(HeldOpen { live: AtomicBool::new(true), entered, release: Mutex::new(held) });
    let scope = Scope::agent(AgentAccess::Full, false, "survey-open", None, live.clone());
    let (done, returned) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let mut session = Session::new(Project::new("Current"));
        let result = session.run_scoped(scope, &Call::command("project.openText", json!({"text": text})));
        let _ = done.send((result, session.project.name));
    });
    opening.recv_timeout(Duration::from_secs(5)).expect("the assigned LAS must start reopening");
    live.live.store(false, Ordering::SeqCst);
    let result = returned.recv_timeout(Duration::from_secs(5));
    drop(release);
    let (result, project) = result.expect("the command must return while the source worker is still held");
    worker.join().unwrap();
    assert!(result.unwrap_err().contains("request cancelled before it was sent"));
    assert_eq!(project, "Current");
}

/// A scoped project replacement starts point cloud opens the desktop can finish drawing.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_scoped_point_cloud_project_draws_after_open() {
    use base64::Engine;

    let path = std::env::temp_dir().join(format!("rustgis-scoped-survey-{}.rgis", std::process::id()));
    let bytes = las_bytes(&[(10.5, 50.5, 350.0, 2)]);
    let mut saved = Session::new(Project::new("Survey"));
    saved
        .run(
            "layer.addDataBytes",
            &json!({
                "fileName": "survey.las",
                "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                "crs": "EPSG:4326",
            }),
        )
        .unwrap();
    saved.run("project.save", &json!({"path": path})).unwrap();

    for revoke in [false, true] {
        let live = Arc::new(Live(AtomicBool::new(true)));
        let scope = Scope::agent(AgentAccess::Full, false, "desktop-survey-open", None, live.clone());
        let mut session = Session::new(Project::default());
        session.in_place_wait = false;
        session.run_scoped(scope, &Call::command("project.open", json!({"path": path}))).unwrap();
        let source = session.map_mut().layers[0].source.as_mut().unwrap();
        assert!(source.is_pending(), "the window installs the source later");
        live.0.store(!revoke, Ordering::SeqCst);
        let view = rustgis_geom::Extent::new(10.0, 50.0, 11.0, 51.0);
        session.map_mut().sync_sources(&view, 100_000.0, true);
        let layer = &session.map().layers[0];
        assert_eq!(layer.dataset.features.len(), usize::from(!revoke), "{:?}", layer.source.as_ref().unwrap().error);
        if revoke {
            assert!(!layer.source.as_ref().unwrap().is_open());
        }
    }
    std::fs::remove_file(path).unwrap();
}

/// Hold the real streamed-input worker before its range send, then revoke its initiating scope.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_streamed_tool_worker_refuses_before_remote_input_send() {
    use std::sync::{Mutex, mpsc};
    struct Held {
        armed: AtomicBool,
        live: AtomicBool,
        polls: std::sync::atomic::AtomicUsize,
        entered: mpsc::SyncSender<()>,
        released: Mutex<mpsc::Receiver<()>>,
    }
    impl Revocation for Held {
        fn allows(&self, _: Effects) -> bool {
            if self.armed.load(Ordering::SeqCst) && self.polls.fetch_add(1, Ordering::SeqCst) == 1 {
                self.entered.send(()).unwrap();
                self.released.lock().unwrap().recv().unwrap();
            }
            self.live.load(Ordering::SeqCst)
        }
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/input.fgb", listener.local_addr().unwrap());
    let mut s = world();
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    let mut source = rustgis_map::source::SourceLayer::default();
    source.path = Some(url);
    s.map_mut().layer_mut(cities).unwrap().source = Some(source);
    let (entered, waiting) = mpsc::sync_channel(1);
    let (release, released) = mpsc::sync_channel(1);
    let live = Arc::new(Held {
        armed: AtomicBool::new(false),
        live: AtomicBool::new(true),
        polls: 0.into(),
        entered,
        released: Mutex::new(released),
    });
    let scope = Scope::agent(crate::policy::AgentAccess::Allow, false, "streamed-worker", None, live.clone());
    let run = s.with_scope(scope, |s| crate::cmd::gp::tool_start(s, "buffer", &json!({"input":"Cities","distance":10}))).unwrap().unwrap();
    let id = run.id;
    live.armed.store(true, Ordering::SeqCst);
    let worker = std::thread::spawn(move || run.run(&rustgis_analysis::control::Control::new()));
    let entered = waiting.recv_timeout(std::time::Duration::from_secs(3));
    live.live.store(false, Ordering::SeqCst);
    let _ = release.send(());
    assert!(entered.is_ok(), "the actual input preparation must inherit its worker's owned predicate");
    assert!(matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    assert!(crate::cmd::gp::tool_complete(&mut s, id, worker.join().unwrap()).is_err());
}

/// The real rustgis-source thread must carry the initiating context through a held source read.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_source_worker_checks_follow_on_send_and_landing() {
    use rustgis_data::source::{Batch, FeatureSource, Request, SourceInfo};
    use std::{
        io::Write,
        sync::{Mutex, mpsc},
        time::Duration,
    };
    struct HeldSource {
        inner: Box<dyn FeatureSource>,
        first: AtomicBool,
        entered: mpsc::SyncSender<()>,
        release: Mutex<mpsc::Receiver<()>>,
        url: String,
    }
    impl FeatureSource for HeldSource {
        fn info(&self) -> &SourceInfo {
            self.inner.info()
        }
        fn read(&self, req: &Request) -> rustgis_data::Result<Batch> {
            if self.first.swap(false, Ordering::SeqCst) {
                assert_eq!(std::thread::current().name(), Some("rustgis-source"));
                self.entered.send(()).unwrap();
                self.release.lock().unwrap().recv().unwrap();
                crate::render::rustgis_tiles::cache::download_blocking_within(&self.url, 64, Duration::from_secs(2))
                    .map_err(rustgis_data::DataError::Format)?;
            }
            self.inner.read(req)
        }
    }
    for revoke in [false, true] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/follow-on", listener.local_addr().unwrap());
        let mut s = world();
        let bytes = Arc::new(rustgis_data::source::fgb::write(&s.map().layer_by_name("Cities").unwrap().dataset).unwrap());
        let inner = rustgis_data::source::open_shared("held.fgb", bytes.clone(), None).unwrap();
        let (entered, waiting) = mpsc::sync_channel(1);
        let (release, released) = mpsc::sync_channel(1);
        let mut source = rustgis_map::source::SourceLayer::from_bytes(
            "held.fgb",
            bytes,
            None,
            Box::new(HeldSource { inner, first: AtomicBool::new(true), entered, release: Mutex::new(released), url }),
        );
        let (scope, live) = assistant(120 + u64::from(revoke));
        let call = Call::adapter("source export", Effects::NONE.with(crate::policy::Effect::Files), Value::Null);
        let p = pending(&s, &scope, &call);
        let completion = s.defer(scope, &call, Some(p.allow())).unwrap();
        s.finish_deferred(completion, |_| source.start(rustgis_geom::Extent::new(-180.0, -85.0, 180.0, 85.0), false)).unwrap();
        waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        live.0.store(!revoke, Ordering::SeqCst);
        release.send(()).unwrap();
        if !revoke {
            let started = std::time::Instant::now();
            let mut peer = loop {
                match listener.accept() {
                    Ok((peer, _)) => break peer,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && started.elapsed() < Duration::from_secs(3) => {
                        std::thread::yield_now()
                    }
                    other => panic!("the allowed actual worker must send: {other:?}"),
                }
            };
            peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").unwrap();
            assert!(matches!(source.poll(true), rustgis_map::source::Polled::Done(_, _)));
        } else {
            assert!(matches!(source.poll(true), rustgis_map::source::Polled::Failed(_)));
            assert!(matches!(listener.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
            assert_eq!(source.window().unwrap().kept, 0);
        }
        assert!(rustgis_data::source::remote::current_still().is_none(), "synchronous reentry restores the caller");
    }
}

/// A notebook cannot change its frozen code while running; model wires and cycle refusal use real commands.
#[test]
fn permission_policy_notebook_self_edit_model_outputs_and_intersections() {
    let mut s = world();
    s.run("notebook.new", &json!({"name":"Self"})).unwrap();
    let script = "layer.visibility {\"layer\":\"Cities\",\"visible\":false}\nnotebook.editCell {\"notebook\":\"Self\",\"cell\":1,\"source\":\"map.zoomIn {}\"}\nmap.zoomOut {}";
    s.run("notebook.editCell", &json!({"notebook":"Self","cell":1,"source":script})).unwrap();
    let old = s.map().layer_by_name("Cities").unwrap().visible;
    let (scope, _) = assistant(122);
    let call = Call::command("notebook.run", json!({"notebook":"Self","cell":1}));
    let p = pending(&s, &scope, &call);
    assert!(s.run_permitted(scope.clone(), p.allow(), &call).is_err());
    assert_eq!(s.map().layer_by_name("Cities").unwrap().visible, old);
    assert!(s.project.notebooks.iter().find(|n| n.name == "Self").unwrap().cells[1].source.contains("notebook.editCell"));
    let graph = json!({"nodes":[
        {"id":"i","kind":"input","layer":"Cities"},
        {"id":"b","kind":"tool","tool":"buffer","params":{"distance":10}},
        {"id":"d","kind":"tool","tool":"dissolve"},
        {"id":"o","kind":"output","name":"Policy zones"}],
        "edges":[{"from":"i","fromPort":"out","to":"b","toPort":"input"},{"from":"b","fromPort":"out","to":"d","toPort":"input"},{"from":"d","fromPort":"out","to":"o","toPort":"in"}]});
    s.run("model.new", &json!({"name":"Wired","graph":graph})).unwrap();
    let call = Call::command("model.run", json!({"name":"Wired"}));
    let p = pending(&s, &scope, &call);
    s.run_permitted(scope.clone(), p.allow(), &call).unwrap();
    assert!(s.map().layer_by_name("Policy zones").is_some());
    let mut cycle = graph.clone();
    cycle["edges"].as_array_mut().unwrap().push(json!({"from":"d","fromPort":"out","to":"b","toPort":"input"}));
    s.run("model.new", &json!({"name":"Cycle","graph":cycle})).unwrap();
    assert!(matches!(
        s.review(&scope, &Call::command("model.run", json!({"name":"Cycle"}))),
        Outcome::Refused(reason) if reason.contains("loop")
    ));
    s.run(
        "task.new",
        &json!({"name":"Imported external","imported":true,"steps":[{"title":"Step","command":"layer.addData","params":{"path": temp_path("never-read.gpkg")}}]}),
    )
    .unwrap();
    let full = Scope::agent(crate::policy::AgentAccess::Full, false, "full", None, Arc::new(Live(AtomicBool::new(true))));
    assert!(s.run_scoped(full, &Call::command("task.run", json!({"task":"Imported external"}))).is_err());
    let nested = s.with_scope(scope.clone(), |s| s.run_scoped(Scope::peer(), &Call::command("map.zoomIn", Value::Null))).unwrap();
    assert!(nested.is_err(), "nested entry cannot widen or switch owner");
    let external = Call::command("layer.addData", json!({"path": temp_path("never-read.gpkg")})).with_request("first");
    let p = pending(&s, &scope, &external);
    assert!(s.run_permitted(scope, p.allow(), &external.with_request("second")).is_err());
}

/// State-dependent declarations follow the source actually used, including saved/default locator paths.
#[test]
fn permission_policy_effects_follow_saved_locator_streamed_and_time_sources() {
    let mut s = world();
    let (scope, _) = assistant(123);
    for p in [json!({"locator":"bare.rgisloc","text":"Austin"}), json!({"text":"Austin"})] {
        let outcome = s.review(&scope, &Call::command("locator.find", p));
        assert!(!matches!(outcome, Outcome::Allowed));
    }
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let mut source = rustgis_map::source::SourceLayer::default();
    source.path = Some("https://example.invalid/data.fgb".into());
    s.map_mut().layer_mut(id).unwrap().source = Some(source);
    assert!(matches!(s.review(&scope, &Call::command("layer.loadAll", json!({"layer":"Cities"}))), Outcome::NeedsApproval(_)));
    s.run("layer.addDataBytes", &json!({"fileName":"scene.tif","data":two_class_b64()})).unwrap();
    s.map_mut().layers.iter_mut().find(|l| l.name == "scene").unwrap().raster.as_mut().unwrap().time_zarr =
        Some(rustgis_map::raster::ZarrTime {
            store: "https://example.invalid/cube.zarr".into(),
            variable: "v".into(),
            dim: "time".into(),
            dates: vec![0., 1.],
            ..Default::default()
        });
    assert!(matches!(s.review(&scope, &Call::command("time.step", json!({"by":1}))), Outcome::NeedsApproval(_)));
}

/// An approval of a layout command is of that layout: one removed and replaced by another with the
/// same name, place and element id is a different layout (#4611).
#[test]
fn permission_policy_a_layout_approval_is_refused_for_a_replacement_of_the_same_name() {
    let mut s = world();
    let made = |s: &mut Session| {
        s.run("layout.new", &json!({"name":"Poster","template":"blank"})).unwrap();
        let id = s.run("layout.addElement", &json!({"kind":"text","text":"x"})).unwrap()["element"].clone();
        s.run("layout.update", &json!({"element":id,"name":"Logo"})).unwrap();
        id
    };
    // Keeps the task's `layer.addUrl` off the network.
    #[cfg(not(target_arch = "wasm32"))]
    {
        s.leave_downloads = true;
    }
    let first = made(&mut s);
    s.run(
        "task.new",
        &json!({"name":"Drop logo","steps":[
            {"title":"Step","command":"layout.removeElement","params":{"element":"Logo"}},
            {"title":"Step","command":"layer.addUrl","params":{"url":"https://example.invalid/no-send.csv"}}
        ]}),
    )
    .unwrap();
    let (scope, _) = assistant(125);
    let call = Call::command("task.run", json!({"task":"Drop logo"}));
    // Control: with the layout untouched, the approved plan runs.
    let p = pending(&s, &scope, &call);
    s.run_permitted(scope.clone(), p.allow(), &call).unwrap();
    assert!(s.project.layouts[0].named("Logo").next().is_none());
    s.run("layout.remove", &json!({"layout":"Poster"})).unwrap();
    made(&mut s);
    let p = pending(&s, &scope, &call);
    s.run("layout.remove", &json!({"layout":"Poster"})).unwrap();
    assert_eq!(made(&mut s), first, "the replacement has the same element id");
    assert!(s.run_permitted(scope, p.allow(), &call).unwrap_err().contains("changed since you approved it"));
    assert!(s.project.layouts[0].named("Logo").next().is_some(), "the new layout's Logo stays");
}

/// The layout states that returned early bind the layout too (#4611): turning a series off, closing
/// and an element update each ask again once the layout is replaced.
#[test]
fn permission_policy_every_layout_state_binds_the_layout() {
    for (command, params) in [
        ("layout.series", json!({"layout":0,"off":true})),
        ("layout.close", json!({})),
        ("layout.update", json!({"layout":0,"element":1,"x":20})),
    ] {
        let mut s = world();
        #[cfg(not(target_arch = "wasm32"))]
        {
            s.leave_downloads = true;
        }
        s.run("layout.new", &json!({"name":"Poster","template":"blank"})).unwrap();
        s.run("layout.addElement", &json!({"kind":"text","text":"x"})).unwrap();
        s.run(
            "task.new",
            &json!({"name":"T","steps":[
                {"title":"Step","command":command,"params":params},
                {"title":"Step","command":"layer.addUrl","params":{"url":"https://example.invalid/no-send.csv"}}
            ]}),
        )
        .unwrap();
        let (scope, _) = assistant(126);
        let call = Call::command("task.run", json!({"task":"T"}));
        let p = pending(&s, &scope, &call);
        s.run("layout.remove", &json!({"layout":"Poster"})).unwrap();
        s.run("layout.new", &json!({"name":"Poster","template":"blank"})).unwrap();
        s.run("layout.addElement", &json!({"kind":"text","text":"x"})).unwrap();
        let refused = s.run_permitted(scope, p.allow(), &call).unwrap_err();
        assert!(refused.contains("changed since you approved it"), "{command}: {refused}");
    }
}

/// A task that renames a layout and then edits it by place runs as approved (#4611): the layout is the
/// same one, so only a replacement, not a rename the task itself makes, asks again.
#[test]
fn permission_policy_a_task_renaming_a_layout_then_updating_it_runs_as_approved() {
    let mut s = world();
    #[cfg(not(target_arch = "wasm32"))]
    {
        s.leave_downloads = true;
    }
    s.run("layout.new", &json!({"name":"Poster","template":"blank"})).unwrap();
    s.run("layout.addElement", &json!({"kind":"text","text":"x"})).unwrap();
    s.run(
        "task.new",
        &json!({"name":"T","steps":[
            {"title":"Rename","command":"layout.rename","params":{"layout":0,"newName":"Sheet"}},
            {"title":"Move","command":"layout.update","params":{"layout":0,"element":1,"x":20}},
            {"title":"Fetch","command":"layer.addUrl","params":{"url":"https://example.invalid/no-send.csv"}}
        ]}),
    )
    .unwrap();
    let (scope, _) = assistant(127);
    let call = Call::command("task.run", json!({"task":"T"}));
    let p = pending(&s, &scope, &call);
    s.run_permitted(scope, p.allow(), &call).unwrap();
    assert_eq!(s.project.layouts[0].name, "Sheet");
}

/// Cross-map frames and detached clipboards bind their actual owners; managed shares bind saved paths.
#[test]
fn permission_policy_stored_cross_map_clipboard_and_managed_share_targets() {
    let mut s = world();
    s.leave_downloads = true;
    let original = s.map().name.clone();
    s.run("map.duplicate", &json!({"name":"Other"})).unwrap();
    s.run("map.activate", &json!({"name":original})).unwrap();
    s.run("layout.new", &json!({"name":"Framed","template":"blank"})).unwrap();
    let frame = s.run("layout.addFrame", &json!({"map":"Other"})).unwrap()["element"].clone();
    s.run(
        "task.new",
        &json!({"name":"Frame export","steps":[
            {"title":"Step","command":"layout.frameZoom","params":{"element":frame,"to":"layer","layer":"Cities"}},
            {"title":"Step","command":"layer.addUrl","params":{"url":"https://example.invalid/no-send.csv"}}
        ]}),
    )
    .unwrap();
    let (scope, _) = assistant(124);
    let call = Call::command("task.run", json!({"task":"Frame export"}));
    let p = pending(&s, &scope, &call);
    s.run("map.activate", &json!({"name":"Other"})).unwrap();
    s.run("layer.remove", &json!({"layer":"Cities"})).unwrap();
    s.run("layer.addDataText", &json!({"name":"Cities","fileName":"Cities.geojson","text":"{\"type\":\"Point\",\"coordinates\":[0,0]}"}))
        .unwrap();
    s.run("map.activate", &json!({"name":original})).unwrap();
    assert!(s.run_permitted(scope.clone(), p.allow(), &call).unwrap_err().contains("changed"));
    assert!(s.take_url_requests().is_empty());
    s.run("layer.copy", &json!({"layer":"Cities"})).unwrap();
    s.run("task.new",&json!({"name":"Paste","steps":[{"title":"Step","command":"layer.paste","params":{"map":"Other"}},{"title":"Step","command":"layer.addUrl","params":{"url":"https://example.invalid/no-send.csv"}}]})).unwrap();
    let call = Call::command("task.run", json!({"task":"Paste"}));
    let p = pending(&s, &scope, &call);
    s.run("layer.copy", &json!({"layer":"Countries"})).unwrap();
    assert!(s.run_permitted(scope.clone(), p.allow(), &call).unwrap_err().contains("changed"));
    let dir = std::env::temp_dir().join(format!("rustgis-policy-stored-{}-{}", std::process::id(), crate::project_log::now_ms()));
    std::fs::create_dir(&dir).unwrap();
    let first = dir.join("first.zip");
    let second = dir.join("second.zip");
    s.run("share.webLayer", &json!({"layer":"Cities","path":first})).unwrap();
    let call = Call::command("share.replaceWebLayer", json!({}));
    let p = pending(&s, &scope, &call);
    assert!(
        p.review()
            .details
            .iter()
            .any(|d| d.targets.iter().any(|n| n.ends_with(" / Cities")) && d.places.iter().any(|n| n == &first.display().to_string()))
    );
    assert!(p.review().defaults.is_none(), "a managed saved source does not act on the unrelated active layer");
    s.run("share.webLayer", &json!({"layer":"Countries","path":second})).unwrap();
    let before = std::fs::read(&second).unwrap();
    assert!(s.run_permitted(scope, p.allow(), &call).unwrap_err().contains("changed"));
    assert_eq!(std::fs::read(&second).unwrap(), before);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A planned paste binds a raster mask's range, not only its raster (#3147): the layer copied again
/// with another range is a changed plan.
#[test]
fn permission_policy_paste_binds_a_raster_masks_range() {
    let mut s = world();
    s.leave_downloads = true;
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().name.clone();
    s.run("layer.mask", &json!({"layer": "Cities", "mask": {"raster": dem, "min": 250}})).unwrap();
    s.run("layer.copy", &json!({"layer": "Cities"})).unwrap();
    let steps = json!([
        {"title": "Step", "command": "layer.paste", "params": {}},
        {"title": "Step", "command": "layer.addUrl", "params": {"url": "https://example.invalid/no-send.csv"}}
    ]);
    s.run("task.new", &json!({"name": "Paste", "steps": steps})).unwrap();
    let (scope, _) = assistant(3147);
    let call = Call::command("task.run", json!({"task": "Paste"}));
    let p = pending(&s, &scope, &call);
    s.run("layer.mask", &json!({"layer": "Cities", "mask": {"raster": dem, "min": 290}})).unwrap();
    s.run("layer.copy", &json!({"layer": "Cities"})).unwrap();
    let e = s.run_permitted(scope, p.allow(), &call).unwrap_err();
    assert!(e.contains("changed"), "{e}");
}

/// Plugin preparation reads a held streamed source before returning its pinned job.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_plugin_preparation_keeps_owner_before_remote_send() {
    #[cfg(not(target_arch = "wasm32"))]
    if isolate_process_test("tests::permission_policy::permission_policy_plugin_preparation_keeps_owner_before_remote_send") {
        return;
    }
    use rustgis_data::source::{Batch, FeatureSource, Request, SourceInfo};
    use std::{
        io::{Read, Write},
        sync::{Mutex, mpsc},
        time::Duration,
    };
    struct Held {
        inner: Box<dyn FeatureSource>,
        entered: mpsc::SyncSender<()>,
        release: Mutex<mpsc::Receiver<()>>,
        url: String,
        first: AtomicBool,
    }
    impl FeatureSource for Held {
        fn info(&self) -> &SourceInfo {
            self.inner.info()
        }
        fn read(&self, request: &Request) -> rustgis_data::Result<Batch> {
            if self.first.swap(false, Ordering::SeqCst) {
                assert!(rustgis_data::source::remote::current_still().is_some(), "actual plugin input preparation owns its carrier");
                self.entered.send(()).unwrap();
                self.release.lock().unwrap().recv().unwrap();
                crate::render::rustgis_tiles::cache::download_blocking_within(&self.url, 64, Duration::from_secs(2))
                    .map_err(rustgis_data::DataError::Format)?;
            }
            self.inner.read(request)
        }
    }
    let plugin = "policy-preparing-owner";
    rustgis_plugins::load(rustgis_plugins::Package::from_zip(&rustgis_plugins::testing::package(plugin, &["edit"])).unwrap(), "test")
        .unwrap();
    for revoke in [false, true] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/input-prepare", listener.local_addr().unwrap());
        let mut s = world();
        let id = s.map().layer_by_name("Cities").unwrap().id;
        let bytes = Arc::new(rustgis_data::source::fgb::write(&s.map().layer(id).unwrap().dataset).unwrap());
        let inner = rustgis_data::source::open_shared("input.fgb", bytes.clone(), None).unwrap();
        let (entered, waiting) = mpsc::sync_channel(1);
        let (release, released) = mpsc::sync_channel(1);
        s.map_mut().layer_mut(id).unwrap().source = Some(rustgis_map::source::SourceLayer::from_bytes(
            "input.fgb",
            bytes,
            None,
            Box::new(Held { inner, entered, release: Mutex::new(released), url, first: AtomicBool::new(true) }),
        ));
        let live = Arc::new(Live(AtomicBool::new(true)));
        let scope = Scope::agent(crate::policy::AgentAccess::Allow, false, "plugin-preparation", None, live.clone());
        let worker = std::thread::spawn(move || {
            let result = s
                .with_scope(scope, |s| crate::cmd::gp::plugin_start(s, "plugin:policy-preparing-owner/x", &json!({"input":"Cities"})))
                .unwrap();
            assert!(rustgis_data::source::remote::current_still().is_none());
            result
        });
        waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        live.0.store(!revoke, Ordering::SeqCst);
        let released_at = std::time::Instant::now();
        release.send(()).unwrap();
        let peer = if !revoke {
            let start = std::time::Instant::now();
            let mut peer = loop {
                match listener.accept() {
                    Ok((peer, _)) => break peer,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && start.elapsed() < Duration::from_secs(3) => {
                        std::thread::yield_now()
                    }
                    other => panic!("live preparation must actually send: {other:?}"),
                }
            };
            peer.set_nonblocking(false).unwrap();
            peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut chunk = [0; 1024];
                let n = peer.read(&mut chunk).unwrap();
                assert!(n > 0 && request.len() + n <= 32_768, "a bounded complete HTTP request");
                request.extend_from_slice(&chunk[..n]);
            }
            assert!(request.starts_with(b"GET /input-prepare HTTP/"));
            peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").unwrap();
            Some(peer)
        } else {
            None
        };
        let result = worker.join().unwrap();
        drop(peer);
        assert_eq!(result.is_err(), revoke, "revoke={revoke}, elapsed={:?}, error={:?}", released_at.elapsed(), result.as_ref().err());
        assert!(matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    }
    rustgis_plugins::unload(plugin);
}

/// Cancellation after a real plugin process starts stops both pinned engine and analysis
/// calls before its valid result is released. The fallback releases and joins a broken run.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_plugin_tools_follow_the_callers_control_while_running() {
    #[cfg(not(target_arch = "wasm32"))]
    if isolate_process_test("tests::permission_policy::permission_policy_plugin_tools_follow_the_callers_control_while_running") {
        return;
    }
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };
    struct Input(rustgis_data::Dataset);
    impl rustgis_analysis::Inputs for Input {
        fn dataset(&self, name: &str) -> Option<&rustgis_data::Dataset> {
            (name == "Cities").then_some(&self.0)
        }
        fn selection(&self, _: &str) -> &[usize] {
            &[]
        }
    }
    let plugin = "policy-plugin-control";
    let tool = "plugin:policy-plugin-control/m";
    let dir = std::env::temp_dir().join(format!("rustgis-policy-plugin-control-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let run = rustgis_plugins::testing::child_run("tests::plugin_process_child");
    std::fs::write(dir.join("plugin.json"), rustgis_plugins::testing::process_manifest(plugin, &[], &run)).unwrap();
    rustgis_plugins::load(rustgis_plugins::Package::from_dir(&dir).unwrap(), "test").unwrap();
    let mut outcomes = Vec::new();
    for engine in [true, false] {
        let mut s = world();
        let before = serde_json::to_value(&s.map().layers).unwrap();
        let ready = dir.join(format!("ready-{engine}"));
        let release = dir.join(format!("release-{engine}"));
        let params = json!({"input":"Cities", "control_ready":ready, "control_release":release});
        let control = rustgis_analysis::control::Control::new();
        let caller = control.clone();
        let (finished, done) = mpsc::sync_channel(1);
        let worker = std::thread::spawn(move || {
            let result = if engine {
                crate::cmd::gp::run_tool_with(&mut s, tool, &params, &caller)
            } else {
                let input = Input(s.map().layer_by_name("Cities").unwrap().dataset.clone());
                rustgis_analysis::run_with(tool, &input, &params, &caller).map(|_| Value::Null)
            };
            finished.send(()).unwrap();
            (s, result)
        });
        let start = Instant::now();
        while !ready.is_file() && !worker.is_finished() && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5)); // test-wait: legacy polling for the plugin readiness file
        }
        let entered = ready.is_file();
        control.cancel();
        let stopped = done.recv_timeout(Duration::from_secs(5)).is_ok();
        std::fs::write(release, b"finish if cancellation was ignored").unwrap();
        let (s, result) = worker.join().unwrap();
        let unchanged = serde_json::to_value(&s.map().layers).unwrap() == before;
        let failed_history = !engine || s.project.gp_history.last().is_some_and(|h| !h.ok && h.outputs.is_empty());
        outcomes.push((engine, entered, stopped, result.err(), unchanged, failed_history));
    }
    let mut clean = world();
    crate::cmd::gp::run_tool_with(&mut clean, tool, &json!({"input":"Cities"}), &rustgis_analysis::control::Control::new()).unwrap();
    assert!(clean.map().layer_by_name("Made").is_some());
    rustgis_plugins::unload(plugin);
    std::fs::remove_dir_all(dir).unwrap();
    for (engine, entered, stopped, error, unchanged, failed_history) in outcomes {
        assert!(
            entered && stopped && error.as_ref().is_some_and(|e| e.contains("cancelled")) && unchanged && failed_history,
            "engine={engine}, entered={entered}, stopped={stopped}, error={error:?}, unchanged={unchanged}, failed_history={failed_history}"
        );
    }
}

/// Choosing another already-active login changes consent without rotating either bearer.
#[test]
fn permission_policy_web_login_reselection_refuses_old_consent_and_landing() {
    use crate::{render::rustgis_tiles::logins, service_logins};
    let mut s = Session::new(Project::default());
    let origin = "https://policy-choice-r15.example.invalid";
    let mut ids = Vec::new();
    for name in ["A", "B"] {
        let id =
            s.run("connection.new", &json!({"kind":"wms","name":name,"address":origin,"auth":"header","keyName":"X-Key"})).unwrap()["id"]
                .as_str()
                .unwrap()
                .to_string();
        s.run("connection.login", &json!({"id":id,"apiKey":format!("RGSYNTH_choice_r15_{name}")})).unwrap();
        ids.push(id);
    }
    s.run("connection.login", &json!({"id":ids[0]})).unwrap();
    let registry = logins::account_identity(s.web_logins.session_id()).unwrap();
    let url = format!("{origin}/roads.geojson");
    let selected_a = service_logins::request(&mut s, None, &url).unwrap();
    let call = Call::command("layer.addUrl", json!({"url":url,"zoom":true})).with_request("choice-r15");
    let (scope, _) = assistant(1501);
    let old = pending(&s, &scope, &call);
    let run = pending(&s, &scope, &call);
    #[cfg(not(target_arch = "wasm32"))]
    {
        s.leave_downloads = true;
    }
    s.run_permitted(scope.clone(), run.allow(), &call).unwrap();
    let request = s.take_url_requests().pop().unwrap();
    assert_eq!(request.params()["url"], selected_a);
    assert_eq!(request.params()["connection"], ids[0]);
    let claim = s.download_started_for(&request).unwrap();
    s.run("connection.login", &json!({"id":ids[1]})).unwrap();
    assert!(registry.is_current(), "reselection keeps both active generations");
    let selected_b = service_logins::request(&mut s, None, &url).unwrap();
    assert_ne!(selected_a, selected_b);
    assert_eq!(logins::apply(&selected_a).unwrap().unwrap().header.unwrap().1, "RGSYNTH_choice_r15_A");
    assert!(s.run_permitted(scope, old.allow(), &call).unwrap_err().contains("changed"));
    assert!(s.take_url_requests().is_empty(), "the old approval started no fresh request");
    assert!(s.download_continues(claim).unwrap_err().contains("account changed"));
    assert!(s.map().layers.is_empty());
}

/// A session choice naming a connection that is gone is no choice: the one connection left at
/// the origin still lends its login, as with no choice at all.
#[test]
fn permission_policy_web_login_stale_choice_falls_back_to_the_sole_connection() {
    use crate::{connections::WEB, render::rustgis_tiles::logins, service_logins};
    let mut s = Session::new(Project::default());
    let origin = "https://policy-stale-choice.example.invalid";
    let definition = json!({"kind":"wms","name":"Only","address":origin,"auth":"header","keyName":"X-Key"});
    let id = s.run("connection.new", &definition).unwrap()["id"].as_str().unwrap().to_string();
    s.run("connection.login", &json!({"id":id,"apiKey":"RGSYNTH_stale_choice"})).unwrap();
    let url = format!("{origin}/roads.geojson");
    let fresh = service_logins::request(&mut s, None, &url).unwrap();
    assert_ne!(fresh, url, "the sole connection's login is lent");
    s.database_logins.select(WEB, origin, "gone");
    let stale = service_logins::request(&mut s, None, &url).unwrap();
    assert_ne!(stale, url, "a choice of a connection that is gone doesn't read anonymously");
    assert_eq!(logins::apply(&stale).unwrap().unwrap().header.unwrap().1, "RGSYNTH_stale_choice");
}

/// Runtime snapshots include absence and this owner's logout, while another Session is separate.
#[test]
fn permission_policy_web_accounts_ignore_other_sessions_and_revoke_owned_sends() {
    use crate::render::rustgis_tiles::logins;
    let mut s = Session::new(Project::default());
    let origin = "https://policy-owner-r15.example.invalid";
    let definition = json!({"kind":"wms","address":origin,"auth":"header","keyName":"X-Key"});
    let id = s.run("connection.new", &definition).unwrap()["id"].as_str().unwrap().to_string();
    let absent = logins::account_identity(s.web_logins.session_id()).unwrap();
    s.run("connection.login", &json!({"id":id,"apiKey":"fake002"})).unwrap();
    assert!(!absent.is_current(), "a newly covering login is a different runtime identity");
    let registry = logins::account_identity(s.web_logins.session_id()).unwrap();
    let (scope, _) = assistant(1502);
    let call = Call::command("layer.addUrl", json!({"url":format!("{origin}/roads.geojson")})).with_request("owner-r15");
    let approved = pending(&s, &scope, &call);
    let mut other = Session::new(Project::default());
    let other_id = other.run("connection.new", &definition).unwrap()["id"].as_str().unwrap().to_string();
    other.run("connection.login", &json!({"id":other_id,"apiKey":"fake003"})).unwrap();
    assert!(registry.is_current());
    #[cfg(not(target_arch = "wasm32"))]
    {
        s.leave_downloads = true;
    }
    s.run_permitted(scope, approved.allow(), &call).unwrap();
    let request = s.take_url_requests().pop().unwrap();
    let claim = s.download_started_for(&request).unwrap();
    let still = s.download_still(claim).unwrap();
    assert!(still());
    s.run("connection.logout", &json!({"id":id})).unwrap();
    assert!(!registry.is_current());
    assert!(!still(), "the actual send predicate sees this owner's logout");
    assert!(!s.download_landed(claim, b"late".to_vec()));
    assert!(s.map().layers.is_empty());
}

/// Both export owners refer to the original map, even when another map is active.
fn map_export_session() -> Session {
    let mut s = Session::new(Project::default());
    let map = s.map().name.clone();
    s.run("layout.new", &json!({"name":"Tile consent","template":"blank"})).unwrap();
    s.run("layout.addFrame", &json!({"map":map})).unwrap();
    s.run("presentation.new", &json!({"name":"Tile consent"})).unwrap();
    s.run("presentation.mapPage", &json!({"map":map})).unwrap();
    s
}

/// Rendering consent binds private tile addresses, including changes hidden by redaction.
#[test]
fn permission_policy_render_exports_bind_raw_tile_sources() {
    use rustgis_map::{TileKind, TileLayer};
    for (i, command) in ["layout.export", "presentation.export", "share.exportMap"].into_iter().enumerate() {
        let mut s = map_export_session();
        s.map_mut().tiles.push(TileLayer::new(
            "Reviewed tiles",
            TileKind::Raster,
            "https://tiles-r16.invalid/{z}/{x}/{y}.png?token=RGSYNTH_render_one",
        ));
        // The unsupported suffix stops the old handler before rendering or writing a file.
        let call = Call::command(command, json!({"path": temp_path("policy-render.unsupported")}));
        let (scope, _) = assistant(1600 + i as u64);
        let approved = pending(&s, &scope, &call);
        assert!(!format!("{:?}", approved.review()).contains("RGSYNTH_render_"));
        s.map_mut().tiles[0].url = "https://tiles-r16.invalid/{z}/{x}/{y}.png?token=RGSYNTH_render_two".into();
        let error = s.run_permitted(scope, approved.allow(), &call).unwrap_err();
        assert!(error.contains("changed"), "{command} admitted a changed tile source: {error}");
    }
}

/// Only maps consumed by the exporter contribute network reach; unrelated maps stay local.
#[test]
fn permission_policy_render_exports_require_referenced_tile_reach() {
    use crate::policy::{AgentAccess, Effect};
    use rustgis_map::{TileKind, TileLayer};
    struct LocalOnly;
    impl Revocation for LocalOnly {
        fn allows(&self, effects: Effects) -> bool {
            !effects.contains(Effect::Network)
        }
    }
    let scope = Scope::agent(AgentAccess::Allow, false, "render-local-r16", None, Arc::new(LocalOnly));
    let mut s = map_export_session();
    s.run("map.duplicate", &json!({"name":"Unused map"})).unwrap();
    let calls =
        ["layout.export", "presentation.export"].map(|command| Call::command(command, json!({"path": temp_path("policy-render.pdf")})));
    for call in &calls {
        assert!(matches!(s.review(&scope, call), Outcome::Allowed), "in-memory maps need no network access");
    }
    s.map_mut().tiles.push(TileLayer::new("Unused tiles", TileKind::Raster, "https://unused-r16.invalid/{z}/{x}/{y}.png"));
    for call in &calls {
        assert!(matches!(s.review(&scope, call), Outcome::Allowed), "an unreferenced map is not rendered");
    }
    let tile = s.map_mut().tiles.pop().unwrap();
    s.project.maps[0].tiles.push(tile);
    for call in &calls {
        assert!(matches!(s.review(&scope, call), Outcome::Refused(_)), "rendering referenced web tiles requires network access");
    }
}

/// Advertised bounds are an in-memory zoom; absent archive/COG bounds require source access.
#[test]
fn permission_policy_zoom_to_tiles_reads_only_unknown_metadata() {
    use crate::policy::AgentAccess;
    use rustgis_map::{TileKind, TileLayer};
    let refuse = Scope::agent(AgentAccess::Refuse, false, "tile-metadata-refuse-r16", None, Arc::new(Live(AtomicBool::new(true))));
    let review = Scope::agent(AgentAccess::Review, false, "tile-metadata-review-r16", None, Arc::new(Live(AtomicBool::new(true))));
    let local = std::env::temp_dir().join("rustgis-policy-r16.mbtiles").display().to_string();
    for (kind, url) in [
        (TileKind::PmTiles, "https://metadata-r16.invalid/map.pmtiles?token=RGSYNTH_metadata"),
        (TileKind::Cog, "https://metadata-r16.invalid/map.tif?token=RGSYNTH_metadata"),
        (TileKind::MbTiles, local.as_str()),
        // A raster TileJSON address (#3760): its document says what it covers.
        (TileKind::Raster, "https://metadata-r16.invalid/tilejson.json?token=RGSYNTH_metadata"),
    ] {
        let mut s = Session::new(Project::default());
        s.map_mut().tiles.push(TileLayer::new("Coverage", kind, url));
        let call = Call::command("map.zoomToTiles", json!({"index":0}));
        assert!(matches!(s.review(&refuse, &call), Outcome::Refused(_)), "{kind:?} metadata needs source access");
        let Outcome::NeedsApproval(approved) = s.review(&review, &call) else { panic!("{kind:?} metadata needs review") };
        assert!(!format!("{:?}", approved.review()).contains("RGSYNTH_metadata"));
        s.map_mut().tiles[0].bounds = Some([-12.0, 40.0, 12.0, 60.0]);
        assert!(matches!(s.review(&refuse, &call), Outcome::Allowed), "stored bounds need no source read");
        assert_eq!(s.run_scoped(refuse.clone(), &call).unwrap()["bounds"], json!([-12.0, 40.0, 12.0, 60.0]));
    }
    let mut s = Session::new(Project::default());
    s.map_mut().tiles.push(TileLayer::new("No metadata", TileKind::Raster, "https://metadata-r16.invalid/{z}/{x}/{y}.png"));
    let call = Call::command("map.zoomToTiles", json!({"index":0}));
    assert!(matches!(s.review(&refuse, &call), Outcome::Allowed), "ordinary XYZ tiles have no metadata read");
    assert!(s.run_scoped(refuse, &call).unwrap_err().contains("doesn't say what it covers"));
}

/// Optional measurement rasters stay optional in both strict automation vehicles.
#[test]
fn permission_policy_layerless_measurement_matches_strict_execution() {
    let mut s = world();
    let (scope, _) = assistant(3501);
    for kind in ["distance", "area"] {
        let params = json!({"kind":kind,"points":[[0,0],[1,0],[1,1]]});
        let direct = s.run("raster.measure", &params).unwrap();
        let script = format!("raster.measure {params}");
        let call = Call::command("script.run", json!({"script":script}));
        let p = pending(&s, &scope, &call);
        let result = s.run_permitted(scope.clone(), p.allow(), &call).unwrap();
        assert_eq!(result["ran"][0]["result"], direct);
        let name = format!("Measure {kind}");
        s.run("task.new", &json!({"name":name,"steps":[{"title":"Measure","command":"raster.measure","params":params}]})).unwrap();
        let call = Call::command("task.run", json!({"task":name}));
        let p = pending(&s, &scope, &call);
        s.run_permitted(scope.clone(), p.allow(), &call).unwrap();
    }
    s.run("layer.addDataBytes", &json!({"fileName":"scene.tif","data":two_class_b64()})).unwrap();
    let params = json!({"kind":"distance","layer":"scene","points":[[0,0],[1,0]]});
    let call = Call::command("script.run", json!({"script":format!("raster.measure {params}")}));
    let p = pending(&s, &scope, &call);
    s.run("layer.remove", &json!({"layer":"scene"})).unwrap();
    let measurements = s.measurements.len();
    assert!(s.run_permitted(scope.clone(), p.allow(), &call).is_err());
    assert_eq!(s.measurements.len(), measurements, "an explicitly selected missing raster remains bound");
    assert!(s.run("raster.measure", &json!({"kind":"volume","points":[[0,0],[1,0],[1,1]]})).is_err());
}

/// In-run renamed inputs retain external reach in the fast preflight and the strict card.
#[test]
fn permission_policy_renamed_streamed_inputs_keep_their_reach() {
    use crate::policy::AgentAccess;
    let mut outcomes = Vec::new();
    for tool in [true, false] {
        let mut s = world();
        let id = s.map().layer_by_name("Cities").unwrap().id;
        let mut source = rustgis_map::source::SourceLayer::default();
        source.path = Some("https://example.invalid/renamed.fgb".into());
        let layer = s.map_mut().layer_mut(id).unwrap();
        layer.source = Some(source);
        layer.selection.clear();
        let read = if tool {
            "gp.run {\"tool\":\"buffer\",\"params\":{\"input\":\"Renamed source\",\"distance\":10}}"
        } else {
            "layer.loadAll {\"layer\":\"Renamed source\"}"
        };
        let script = format!("layer.rename {{\"layer\":\"Cities\",\"name\":\"Renamed source\"}}\n{read}");
        let (scope, _) = assistant(3502 + u64::from(tool));
        let call = Call::script(&script);
        let needs_approval = matches!(s.review(&scope, &call), Outcome::NeedsApproval(_));
        let strict = Call::command("script.run", json!({"script":script}));
        let p = pending(&s, &scope, &strict);
        let operation = if tool { "buffer " } else { "layer.loadAll " };
        let shown_as_external = p.review().steps.iter().any(|step| step.starts_with(operation));
        outcomes.push((operation, needs_approval, shown_as_external));
        // A late refusal must still restore the earlier rename; no source read is permitted.
        let before = serde_json::to_value(&s.project).unwrap();
        let refuse = Scope::agent(AgentAccess::Refuse, false, "rename-no-io", None, Arc::new(Live(AtomicBool::new(true))));
        assert!(s.run_scoped(refuse, &call).is_err());
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
    }
    assert!(outcomes.iter().all(|(_, asks, shown)| *asks && *shown), "{outcomes:?}");
}

/// Training read whole from a layer read in place reaches its source, as Load All does; the
/// same layer in memory reaches nothing.
#[test]
fn permission_policy_training_read_whole_reaches_its_source() {
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName":"scene.tif","data":two_class_b64()})).unwrap();
    let (scope, _) = assistant(3602);
    let calls = [
        Call::command("dl.train", json!({"layer":"scene","training":"Countries","classField":"name"})),
        Call::command("dl.classify", json!({"layer":"scene","training":"Countries","classField":"name"})),
        Call::command("raster.classifySupervised", json!({"layer":"scene","training":"Countries","classField":"name"})),
    ];
    let reaches = |s: &Session, call: &Call| matches!(s.review(&scope, call), Outcome::NeedsApproval(_));
    assert!(calls.iter().all(|call| !reaches(&s, call)), "in memory: nothing to approve");
    let id = s.map().layer_by_name("Countries").unwrap().id;
    let mut source = rustgis_map::source::SourceLayer::default();
    source.path = Some("https://example.invalid/countries.fgb".into());
    s.map_mut().layer_mut(id).unwrap().source = Some(source);
    for call in &calls {
        let approved = pending(&s, &scope, call);
        assert!(approved.review().why.contains("internet"), "{:?}", approved.review().why);
    }
}

/// Converting the labels of, or exporting a report of, a layer read in place reads it whole, so
/// the call reaches its source; the same layer in memory reaches no network.
#[test]
fn permission_policy_labels_and_reports_read_whole_reach_their_source() {
    let mut s = world();
    s.run("report.new", &json!({"layer":"Cities"})).unwrap();
    let (scope, _) = assistant(3603);
    let convert = Call::command("labels.convert", json!({"layer":"Cities"}));
    let export = Call::command("report.export", json!({"path":"/tmp/report.pdf"}));
    let internet = |s: &Session, call: &Call| match s.review(&scope, call) {
        Outcome::NeedsApproval(p) => p.review().why.contains("internet"),
        _ => false,
    };
    assert!(!internet(&s, &convert) && !internet(&s, &export), "in memory: no network");
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let mut source = rustgis_map::source::SourceLayer::default();
    source.path = Some("https://example.invalid/cities.fgb".into());
    s.map_mut().layer_mut(id).unwrap().source = Some(source);
    assert!(internet(&s, &convert), "labels.convert");
    assert!(internet(&s, &export), "report.export");

    // The report's own layer in memory, the web source only under its records (a subreport) or
    // in a report it appends: the export reads those whole too.
    for under in ["subreport", "appended"] {
        let mut s = world();
        s.run("report.new", &json!({"layer":"Countries","name":"Main"})).unwrap();
        if under == "subreport" {
            s.run("data.relate", &json!({"name":"Country of city","origin":"Countries","originKey":"name","destination":"Cities","destinationKey":"adm0name"})).unwrap();
            s.run("report.subreport", &json!({"report":"Main","relationship":"Country of city"})).unwrap();
        } else {
            s.run("report.new", &json!({"layer":"Cities","name":"Appended"})).unwrap();
            s.run("report.relatedReport", &json!({"report":"Main","related":"Appended"})).unwrap();
        }
        let export = Call::command("report.export", json!({"report":"Main","path":"/tmp/report.pdf"}));
        assert!(!internet(&s, &export), "{under}: in memory");
        let id = s.map().layer_by_name("Cities").unwrap().id;
        let mut source = rustgis_map::source::SourceLayer::default();
        source.path = Some("https://example.invalid/cities.fgb".into());
        s.map_mut().layer_mut(id).unwrap().source = Some(source);
        assert!(internet(&s, &export), "{under}: its layer read whole from the web");
    }
}

/// A report whose layout page draws web tiles, its own or an appended report's, by a frame's map or
/// by the theme it follows, needs the network to be exported, as the layout itself does; one that
/// draws none doesn't, though its map shows some.
#[test]
fn permission_policy_a_report_s_page_with_web_tiles_reaches_the_network() {
    struct LocalOnly;
    impl Revocation for LocalOnly {
        fn allows(&self, effects: Effects) -> bool {
            !effects.contains(crate::policy::Effect::Network)
        }
    }
    let scope = Scope::agent(AgentAccess::Allow, false, "report-tiles", None, Arc::new(LocalOnly));
    let mut s = world();
    let tiles = |s: &mut Session, shown: bool| s.map_mut().tiles.iter_mut().for_each(|t| t.visible = shown);
    s.map_mut().tiles.push(rustgis_map::TileLayer::new("Web", rustgis_map::TileKind::Raster, "https://example.com/{z}/{x}/{y}.png"));
    s.run("map.theme.add", &json!({"name":"Web"})).unwrap();
    s.run("layout.new", &json!({"name":"Page","template":"blank"})).unwrap();
    let frame = s.run("layout.addFrame", &json!({})).unwrap()["element"].clone();
    for name in ["Plain", "Paged", "Main"] {
        s.run("report.new", &json!({"layer":"Cities","name":name})).unwrap();
    }
    s.run("report.existingTemplate", &json!({"report":"Paged","layout":"Page","end":false})).unwrap();
    s.run("report.relatedReport", &json!({"report":"Main","related":"Paged"})).unwrap();
    let refused = |s: &Session| {
        let path = std::env::temp_dir().join("rustgis-never.pdf");
        let layout = Call::command("layout.export", json!({"layout":"Page","path":path}));
        let reports = ["Plain", "Paged", "Main"].map(|name| Call::command("report.export", json!({"report":name,"path":path})));
        let refused = |call: &Call| matches!(s.review(&scope, call), Outcome::Refused(_));
        (refused(&layout), reports.each_ref().map(refused))
    };
    assert_eq!(refused(&s), (true, [false, true, true]));
    tiles(&mut s, false);
    assert_eq!(refused(&s), (false, [false; 3]));
    s.run("layout.update", &json!({"element":frame,"theme":"Web"})).unwrap();
    assert_eq!(refused(&s), (true, [false, true, true]), "the theme's tiles");
    // A PNG holds the first page only: a layout anywhere after it doesn't count there (#6227).
    for name in ["Covered", "Ended", "Renamed"] {
        s.run("report.new", &json!({"layer":"Cities","name":name})).unwrap();
    }
    s.run("report.supplementalPage", &json!({"report":"Covered","title":"Cover","end":false})).unwrap();
    s.run("report.existingTemplate", &json!({"report":"Covered","layout":"Page","end":false})).unwrap();
    s.run("report.existingTemplate", &json!({"report":"Ended","layout":"Page","end":true})).unwrap();
    // One gone makes no page: the next is the first.
    s.run("layout.new", &json!({"name":"Gone","template":"blank"})).unwrap();
    for layout in ["Gone", "Page"] {
        s.run("report.existingTemplate", &json!({"report":"Renamed","layout":layout,"end":false})).unwrap();
    }
    s.run("layout.remove", &json!({"layout":"Gone"})).unwrap();
    for (name, first, any) in [
        ("Plain", false, false),
        ("Paged", true, true),
        ("Main", false, true),
        ("Covered", false, true),
        ("Ended", false, true),
        ("Renamed", true, true),
    ] {
        let i = s.project.reports.iter().position(|r| r.name == name).unwrap();
        let (_, pages) = crate::cmd::report::pages(&s, i).unwrap();
        let drawn = |page: &rustgis_render::report::Page| matches!(page, rustgis_render::report::Page::Layout(_));
        assert_eq!((pages.first().is_some_and(drawn), pages.iter().any(drawn)), (first, any), "{name}'s pages");
        for (file, reaches) in [("rustgis-never.png", first), ("rustgis-never.PNG", first), ("rustgis-never.pdf", any)] {
            let call = Call::command("report.export", json!({"report":name,"path":std::env::temp_dir().join(file)}));
            assert_eq!(matches!(s.review(&scope, &call), Outcome::Refused(_)), reaches, "{name} as {file}");
        }
    }
}

/// In-memory range reads need Network, while local paths and external drivers retain Files.
#[test]
fn permission_policy_remote_range_reads_need_only_network() {
    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().selection.clear();
    let (scope, _) = assistant(3601);
    for (path, driver, files, network) in [
        ("https://example.invalid/roads.fgb", false, false, true),
        ("http://example.invalid/roads.parquet?subset=all", false, false, true),
        ("s3://example/roads.geoparquet", false, false, true),
        ("/local/roads.fgb", false, true, false),
        ("https://example.invalid/roads.fgb", true, true, true),
    ] {
        let mut source = rustgis_map::source::SourceLayer::default();
        source.path = Some(path.into());
        source.gdal = driver.then(|| rustgis_map::source::GdalOrigin {
            path: "external-driver-source".into(),
            layer: "roads".into(),
            family: None,
            crs: None,
        });
        s.map_mut().layer_mut(id).unwrap().source = Some(source);
        for call in [
            Call::command("layer.loadAll", json!({"layer":"Cities"})),
            Call::tool("buffer", json!({"input":"Cities","distance":10})),
            Call::command("gp.spatialJoin", json!({"target":"Cities","join":"Countries","output":"Joined"})),
        ] {
            let approved = pending(&s, &scope, &call);
            let why = &approved.review().why;
            assert_eq!(why.contains("files"), files, "{path}: {why}");
            assert_eq!(why.contains("internet"), network, "{path}: {why}");
        }
    }
}

/// Unicode folds do not alias distinct executor names, for prior renames or new outputs.
#[test]
fn permission_policy_planned_names_use_executor_ascii_case() {
    let mut s = world();
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    let countries = s.map().layer_by_name("Countries").unwrap().id;
    let (scope, _) = assistant(3602);
    let call = Call::command(
        "script.run",
        json!({"script":
            "layer.rename {\"layer\":\"Cities\",\"name\":\"K\"}\nlayer.rename {\"layer\":\"Countries\",\"name\":\"K\"}\nlayer.visibility {\"layer\":\"k\",\"visible\":false}\nlayer.visibility {\"layer\":\"K\",\"visible\":true}"
        }),
    );
    let approved = pending(&s, &scope, &call);
    s.run_permitted(scope.clone(), approved.allow(), &call).unwrap();
    assert_eq!(s.map().layer_by_name("k").unwrap().id, cities);
    assert!(!s.map().layer(cities).unwrap().visible);
    assert_eq!(s.map().layer_by_name("K").unwrap().id, countries);
    assert!(s.map().layer(countries).unwrap().visible);
    for first in [
        format!(
            "layer.addDataText {}",
            json!({"name":"Kelvin","fileName":"point.geojson","text":"{\"type\":\"Point\",\"coordinates\":[0,0]}"})
        ),
        "gp.run {\"tool\":\"buffer\",\"params\":{\"input\":\"K\",\"distance\":10,\"output\":\"Kelvin\"}}".into(),
    ] {
        for next in [
            "layer.visibility {\"layer\":\"Kelvin\",\"visible\":false}",
            "gp.run {\"tool\":\"buffer\",\"params\":{\"input\":\"Kelvin\",\"distance\":10}}",
        ] {
            let call = Call::command("script.run", json!({"script":format!("{first}\n{next}")}));
            assert!(
                matches!(s.review(&scope, &call), Outcome::Refused(reason)
                    if reason.contains("Kelvin") && (reason.contains("no layer") || reason.contains("no earlier output"))),
                "Unicode-distinct missing outputs must refuse before execution"
            );
        }
    }
}

/// Secondary optional inputs must retain future names for the planner's existing alias resolver.
#[test]
fn permission_policy_stretch_like_keeps_its_renamed_raster_target() {
    let mut s = world();
    for file in ["scene.tif", "template.tif"] {
        s.run("layer.addDataBytes", &json!({"fileName":file,"data":two_class_b64()})).unwrap();
    }
    let (scope, _) = assistant(3504);
    let call = Call::command(
        "script.run",
        json!({"script":
            "layer.rename {\"layer\":\"scene\",\"name\":\"Renamed scene\"}\nlayer.rename {\"layer\":\"template\",\"name\":\"Renamed template\"}\nraster.stretch {\"layer\":\"Renamed scene\",\"like\":\"Renamed template\"}"
        }),
    );
    let p = pending(&s, &scope, &call);
    let detail = p.review().details.iter().find(|d| d.operation == "raster.stretch").unwrap();
    assert!(detail.targets.iter().any(|t| t.ends_with(" / scene")), "{detail:?}");
    assert!(detail.targets.iter().any(|t| t.ends_with(" / template")), "the actual secondary raster must appear: {detail:?}");
    s.run_permitted(scope, p.allow(), &call).unwrap();
    assert!(s.map().layer_by_name("Renamed scene").is_some());
    assert!(s.map().layer_by_name("Renamed template").is_some());
}

/// The save executor already retires the old trust key before the shared post-handler hook.
#[test]
fn permission_policy_model_rename_does_not_leave_old_name_trust() {
    let mut s = world();
    let graph = json!({"nodes":[{"id":"i","kind":"input","layer":"Cities"},{"id":"b","kind":"tool","tool":"buffer","params":{"distance":10}}],
        "edges":[{"from":"i","fromPort":"out","to":"b","toPort":"input"}]});
    s.run("model.new", &json!({"name":"Original","graph":graph})).unwrap();
    let original = s.item_content("model", "Original").unwrap();
    assert!(s.item_trusted("model", "Original"));
    s.run("model.save", &json!({"name":" Original ","rename":" Renamed ","graph":graph})).unwrap();
    assert!(s.item_trusted("model", "Renamed"));
    assert!(!s.trusted_models.contains_key("original"));
    s.run("model.new", &json!({"name":"Original","graph":graph,"imported":true})).unwrap();
    assert_eq!(s.item_content("model", "Original").unwrap(), original, "the recreated executable content is identical");
    assert!(!s.item_trusted("model", "Original"));
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.item_trusted("model", "Renamed"));
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.item_trusted("model", "Original"));
    assert!(s.project.models.iter().all(|m| m.name != "Renamed"));
}

/// An ignored field on a trusted editor cannot confer trust on another item's unchanged code.
#[test]
fn permission_policy_ignored_rename_does_not_promote_another_task() {
    let mut s = world();
    s.run("task.new", &json!({"name":"Authored","steps":[]})).unwrap();
    s.run(
        "task.new",
        &json!({"name":"Foreign","imported":true,"steps":[
            {"title":"Foreign source","command":"layer.addUrl","params":{"url":"https://example.invalid/foreign.csv"}}
        ]}),
    )
    .unwrap();
    let foreign = s.item_content("task", "Foreign").unwrap();
    assert!(s.item_trusted("task", "Authored"));
    assert!(!s.item_trusted("task", "Foreign"));
    s.run("task.addStep", &json!({"task":"Authored","title":"Zoom","command":"map.zoomIn","rename":"Foreign"})).unwrap();
    assert_eq!(s.item_content("task", "Foreign").unwrap(), foreign);
    assert!(!s.item_trusted("task", "Foreign"), "an ignored field must not promote unchanged imported code");
    assert!(s.item_trusted("task", "Authored"), "the actual user-edited task retains its content record");
}

/// A rename past the name's limit is refused when it runs (#1817), so strict review files no
/// spelling for it: a later step naming the first 200 characters finds no layer, and is refused,
/// rather than approved against a rename that won't happen. At the limit, the spelling is filed.
#[test]
fn permission_policy_rename_past_the_limit_files_no_spelling() {
    let s = world();
    let (scope, _) = assistant(3506);
    let script = |name: &str, step: &str| {
        let rename = json!({"layer": "Cities", "name": name});
        let hide = json!({"layer": step, "visible": false});
        Call::command("script.run", json!({"script": format!("layer.rename {rename}\nlayer.visibility {hide}")}))
    };
    let long = "é".repeat(201);
    let prefix: String = long.chars().take(200).collect();
    assert!(
        matches!(s.review(&scope, &script(&long, &prefix)), Outcome::Refused(e) if e.contains("no layer")),
        "the cut spelling names nothing"
    );
    assert!(matches!(s.review(&scope, &script(&prefix, &prefix)), Outcome::NeedsApproval(_)), "a name at the limit is filed");
}

/// Strict consent refuses a name collision instead of guessing which layer execution will select.
#[test]
fn permission_policy_rename_collision_refuses_only_strict_review() {
    let s = world();
    let params = json!({"layer":"Cities","name":" Countries "});
    let call = Call::command("script.run", json!({"script":format!("layer.rename {params}")}));
    let (scope, _) = assistant(3505);
    let before = serde_json::to_value(&s.project).unwrap();
    assert!(matches!(s.review(&scope, &call), Outcome::Refused(e) if e.contains("share another layer's name")));
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "refusal never executes the rename");

    let call = Call::command(
        "script.run",
        json!({"script":
            "layer.rename {\"layer\":\"Cities\",\"name\":\"Fresh\"}\nlayer.rename {\"layer\":\"Countries\",\"name\":\"Fresh\"}"
        }),
    );
    assert!(matches!(s.review(&scope, &call), Outcome::Refused(e) if e.contains("share another layer's name")));
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "planned collisions are refused before either rename");

    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let call = Call::command(
        "script.run",
        json!({"script":
            "layer.rename {\"layer\":\"Cities\",\"name\":\"Fresh\"}\nlayer.rename {\"layer\":\"Fresh\",\"name\":\"Fresh\"}"
        }),
    );
    let p = pending(&s, &scope, &call);
    s.run_permitted(scope.clone(), p.allow(), &call).unwrap();
    assert_eq!(s.map().layer(id).unwrap().name, "Fresh", "a repeat rename of the same bound object remains allowed");

    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    s.run("layer.rename", &params).unwrap();
    assert_eq!(s.map().layer(id).unwrap().name, "Countries", "ordinary User naming remains unchanged");
    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let allow =
        Scope::agent(crate::policy::AgentAccess::Allow, false, "rename-collision-allow", None, Arc::new(Live(AtomicBool::new(true))));
    let call = Call::script(&format!("layer.rename {params}"));
    assert!(matches!(s.review(&allow, &call), Outcome::Allowed));
    s.run_scoped(allow, &call).unwrap();
    assert_eq!(s.map().layer(id).unwrap().name, "Countries", "the Allow ingress retains its existing convention");
}

/// Mask and elevation metadata retain names that only exist after an earlier planned rename.
#[test]
fn permission_policy_renamed_mask_and_elevation_keep_their_targets() {
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName":"scene.tif","data":two_class_b64()})).unwrap();
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    let (scope, _) = assistant(3506);
    for params in [json!({"layer":"Cities","mask":"Cities"}), json!({"layer":"Countries","mask":"Countries"})] {
        let call = Call::command("script.run", json!({"script":format!("layer.mask {params}")}));
        assert!(matches!(s.review(&scope, &call), Outcome::Refused(_)), "known nonpolygon and self masks remain refused");
    }
    assert!(s.run("edit.elevation", &json!({"mode":"surface","surface":"Cities"})).is_err());
    let call = Call::command(
        "script.run",
        json!({"script":
            "layer.rename {\"layer\":\"Countries\",\"name\":\"Renamed mask\"}\nlayer.rename {\"layer\":\"Cities\",\"name\":\"Renamed cities\"}\nlayer.rename {\"layer\":\"scene\",\"name\":\"Renamed surface\"}\nlayer.mask {\"layer\":\"Renamed cities\",\"mask\":\"Renamed mask\"}\nedit.elevation {\"mode\":\"surface\",\"surface\":\"Renamed surface\"}"
        }),
    );
    let p = pending(&s, &scope, &call);
    let mask = p.review().details.iter().find(|d| d.operation == "layer.mask").unwrap();
    assert!(mask.targets.iter().any(|t| t.ends_with(" / Countries")), "{mask:?}");
    assert!(mask.targets.iter().any(|t| t.ends_with(" / Cities")), "{mask:?}");
    let elevation = p.review().details.iter().find(|d| d.operation == "edit.elevation").unwrap();
    assert!(elevation.targets.iter().any(|t| t.ends_with(" / scene")), "{elevation:?}");
    s.run_permitted(scope, p.allow(), &call).unwrap();
    assert_eq!(s.map().layer(cities).unwrap().mask.as_deref(), Some("Renamed mask"));
    assert!(matches!(&s.map().editing.settings.elevation, rustgis_map::design::Elevation::Surface(name) if name == "Renamed surface"));
}

/// A failed drain can restore untouched queued work, but cannot revive terminally retired work.
#[test]
fn permission_policy_rollback_keeps_retired_url_requests_consumed() {
    let mut s = world();
    s.leave_downloads = true;
    let (owner, live) = assistant(245);
    let call = Call::command("layer.addUrl", json!({"url":"https://rollback.invalid/revoked.csv"}));
    let p = pending(&s, &owner, &call);
    s.run_permitted(owner, p.allow(), &call).unwrap();
    s.request_url(&json!({"url":"https://rollback.invalid/untouched.csv"})).unwrap();
    live.0.store(false, Ordering::SeqCst);
    let mark = s.notice_mark();
    assert!(
        s.guarded("Failed request drain", true, |s| {
            s.take_url_requests();
            Err("fail after retiring a revoked request".into())
        })
        .is_err()
    );
    live.0.store(true, Ordering::SeqCst);
    let remaining = s.take_url_requests();
    let addresses: Vec<_> = remaining.iter().map(|q| q.params()["url"].as_str().unwrap()).collect();
    assert_eq!(addresses, ["https://rollback.invalid/untouched.csv"], "rollback cannot revive retired authority");
    assert_eq!(s.notices_since(mark).iter().filter(|n| n.text.contains("revoked before it started")).count(), 1);
}

/// A script sent as a call (the MCP vehicle, not `script.run`) gives the project its coordinate
/// system at the line that adds the first layer with one, as a script run by itself does.
#[test]
fn permission_policy_a_called_script_gives_the_project_its_system() {
    let dir = std::env::temp_dir().join(format!("rustgis-called-script-crs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("bern.gpkg");
    let mut w = Session::new(Project::default());
    w.run("project.coordinateSystem", &json!({"crs": "EPSG:2056"})).unwrap();
    w.run("layer.template", &json!({"template": "points", "name": "Bern"})).unwrap();
    w.map_mut().editing.settings.enabled = true;
    w.run("edit.addFeature", &json!({"layer": "Bern", "geometry": {"type": "Point", "coordinates": [7.43863, 46.95108]}})).unwrap();
    w.run("share.exportLayer", &json!({"layer": "Bern", "path": path})).unwrap();
    let mut s = Session::new(Project::default());
    s.run("project.coordinateSystem", &json!({"fromFirstLayer": true})).unwrap();
    let (scope, _) = assistant(26670);
    let call = Call::script(&format!("layer.addData {}\nmap.new {}", json!({"path": path}), json!({"name": "After"})));
    let approved = pending(&s, &scope, &call);
    s.run_permitted(scope, approved.allow(), &call).unwrap();
    assert_eq!(s.project.coordinate_system, Some(rustgis_data::raster::Crs::Epsg(2056)));
    assert_eq!(s.map().projection.code(), "EPSG:2056");
    std::fs::remove_dir_all(&dir).ok();
}

/// The assistant at full access, and at the default.
fn full_and_ask(id: u64) -> (Scope, Scope) {
    let (ask, _) = assistant(id);
    (ask.clone().with_access(AssistantAccess::Full), ask)
}

/// Full access runs ordinary file and web operations, scripts, tasks and installed plugins without a
/// review; the default still asks for each, and remembers only files and the internet.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_assistant_full_access_runs_what_ask_waits_for() {
    if isolate_process_test("tests::permission_policy::permission_policy_assistant_full_access_runs_what_ask_waits_for") {
        return;
    }
    let path = std::env::temp_dir().join(format!("rustgis-engine-full-access-{}.geojson", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let path = path.to_string_lossy().into_owned();
    let mut s = world();
    s.leave_downloads = true;
    plugin("policy-full-plugin", &["edit"]);
    let step = json!({"title":"Export","command":"share.exportLayer","params":{"layer":"Cities","path":path}});
    s.run("task.new", &json!({"name":"Export cities","steps":[step]})).unwrap();
    let (full, ask) = full_and_ask(35681);
    let calls = [
        (Call::command("share.exportLayer", json!({"layer":"Cities","path":path})), true),
        (Call::command("map.addTiles", json!({"url":"https://example.com/{z}/{x}/{y}.png"})), true),
        (Call::command("script.run", json!({"script":"select.clear"})), false),
        (Call::command("task.run", json!({"task":"Export cities"})), false),
        (Call::command("plugin:policy-full-plugin/h", Value::Null), false),
        (Call::tool("plugin:policy-full-plugin/x", json!({"input":"Cities"})), false),
    ];
    for (call, remembered) in &calls {
        let asked = pending(&s, &ask, call);
        assert_eq!(asked.review().remember, *remembered, "{}", asked.review().what);
        assert!(matches!(s.review(&full, call), Outcome::Allowed), "{}", asked.review().what);
    }
    s.run_scoped(full.clone(), &calls[0].0).unwrap();
    assert!(std::fs::metadata(&path).unwrap().len() > 0);
    std::fs::remove_file(&path).unwrap();
    s.run_scoped(full.clone(), &calls[3].0).unwrap();
    assert!(std::fs::metadata(&path).unwrap().len() > 0, "a task of the user's own runs through");
    // A task from a file keeps to project edits at any level.
    s.run("task.new", &json!({"name":"From a file","imported":true,"steps":[step]})).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(s.run_scoped(full.clone(), &Call::command("task.run", json!({"task":"From a file"}))).is_err());
    assert!(!std::path::Path::new(&path).exists());
    // Another caller's scope isn't widened by it.
    let refused = Scope::agent(crate::policy::AgentAccess::Refuse, false, "not-the-assistant", None, Arc::new(Live(AtomicBool::new(true))));
    for other in [refused.with_access(AssistantAccess::Full), Scope::peer().with_access(AssistantAccess::Full)] {
        assert!(matches!(s.review(&other, &calls[0].0), Outcome::Refused(_)));
    }
    rustgis_plugins::unload("policy-full-plugin");
}

#[test]
fn permission_policy_assistant_full_access_refuses_unplannable_task_before_its_first_step() {
    let mut s = world();
    s.run(
        "task.new",
        &json!({"name":"Two steps","steps":[
            {"title":"Rename","command":"layer.rename","params":{"layer":"Cities","name":"Renamed"}},
            {"title":"Run task","command":"task.run","params":{}}
        ]}),
    )
    .unwrap();
    let (full, ask) = full_and_ask(35685);
    let call = Call::command("task.run", json!({"task":"Two steps"}));
    for scope in [full.clone(), ask] {
        let Outcome::Refused(why) = s.review(&scope, &call) else { panic!("the task must be refused before execution") };
        assert!(why.contains("step 2 would run another task"), "{why}");
    }
    assert!(s.run_scoped(full, &call).unwrap_err().contains("step 2 would run another task"));
    assert!(s.map().layer_by_name("Cities").is_some());
    assert!(s.map().layer_by_name("Renamed").is_none());
}

#[test]
fn permission_policy_assistant_full_access_can_run_an_oversized_plan_step_by_step() {
    let mut s = world();
    let (full, ask) = full_and_ask(35690);
    let script = format!("# {}\nlayer.rename {{\"layer\":\"Cities\",\"name\":\"Renamed\"}}", "a".repeat(70 * 1024));
    let call = Call::command("script.run", json!({"script":script}));
    assert!(matches!(s.review(&ask, &call), Outcome::Refused(why) if why.contains("too large to freeze")));
    assert!(matches!(s.review(&full, &call), Outcome::Allowed));
    s.run_scoped(full, &call).unwrap();
    assert!(s.map().layer_by_name("Renamed").is_some());
}

#[test]
fn permission_policy_assistant_full_access_refuses_generated_imports() {
    let mut s = world();
    let (full, ask) = full_and_ask(35686);
    for (id, params) in [("project.importQgis", json!({"text":"<qgis/>"})), ("project.importGeolibre", json!({"text":"{}"}))] {
        let call = Call::command(id, params);
        for scope in [&full, &ask] {
            let Outcome::Refused(why) = s.review(scope, &call) else { panic!("{id} must be imported by the user") };
            assert!(why.contains("import it yourself"), "{why}");
        }
        assert!(s.run_scoped(full.clone(), &call).unwrap_err().contains("approval"), "{id}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_full_access_binds_relative_publication_coverage() {
    if isolate_process_test("tests::permission_policy::permission_policy_full_access_binds_relative_publication_coverage") {
        return;
    }
    let root = std::env::temp_dir().join(format!("rustgis-policy-coverage-{}", std::process::id()));
    std::fs::create_dir_all(root.join("plugins")).unwrap();
    let mut s = world();
    rustgis_plugins::store::set_dir(Some(root.join("plugins")));
    // A command's relative path is read from the saved project's folder (#3390); the snapshot
    // adapter's from the working folder.
    s.path = Some(root.join("atlas.rgis"));
    let cwd = std::env::current_dir().unwrap();
    std::env::set_current_dir(&root).unwrap();
    let (full, _) = full_and_ask(36281);
    let publication = |coverage| Call::command("layout.publication", json!({"coverage": coverage, "title": "/tmp/report"}));
    let outside = outside_agent(AssistantAccess::Full);
    pending(&s, &outside, &publication("plugins/coverage.png"));
    assert!(matches!(s.review(&outside, &publication("coverage.png")), Outcome::Allowed));
    let cli_yes = Scope::agent(AgentAccess::CliYes, false, "cli", None, Arc::new(Live(AtomicBool::new(true))));
    pending(&s, &cli_yes, &publication("plugins/coverage.png"));
    assert!(matches!(s.review(&cli_yes, &publication("coverage.png")), Outcome::Allowed));
    let snapshot = |save_path| Call::adapter("snapshot", Effects::NONE.with(crate::policy::Effect::Files), json!({"save_path":save_path}));
    pending(&s, &outside, &snapshot(" plugins/snapshot.png "));
    assert!(matches!(s.review(&outside, &snapshot("snapshot.png")), Outcome::Allowed));
    let protected = s.review(&full, &publication("plugins/coverage.png"));
    let ordinary = s.review(&full, &publication("coverage.png"));
    let beside = root.join("plugins").join("coverage.png").display().to_string();
    std::env::set_current_dir(cwd).unwrap();
    std::fs::remove_dir_all(root).unwrap();
    match protected {
        Outcome::NeedsApproval(approval) => {
            assert!(!approval.review().remember);
            assert!(approval.review().details.iter().any(|step| step.places.contains(&beside)), "{:?}", approval.review().details);
        }
        Outcome::Allowed => panic!("the relative coverage destination needs approval"),
        Outcome::Refused(error) => panic!("refused instead of approving the relative coverage destination: {error}"),
    }
    assert!(matches!(ordinary, Outcome::Allowed));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_full_access_checks_reopened_export_sources() {
    if isolate_process_test("tests::permission_policy::permission_policy_full_access_checks_reopened_export_sources") {
        return;
    }
    let root = std::env::temp_dir().join(format!("rustgis-policy-reopened-{}", std::process::id()));
    let plugins = root.join("plugins");
    std::fs::create_dir_all(&plugins).unwrap();
    rustgis_plugins::store::set_dir(Some(plugins.clone()));
    let mut s = Session::new(Project::default());
    let ordinary = grid_fgb("policy-reopened", 2);
    let protected = plugins.join("sites.fgb");
    std::fs::copy(&ordinary, &protected).unwrap();
    for (name, path) in [("Ordinary", &ordinary), ("Protected", &protected)] {
        s.run("layer.addData", &json!({"path":path,"name":name,"stream":true})).unwrap();
        assert!(s.map().layer_by_name(name).unwrap().is_streamed());
    }
    let (full, _) = full_and_ask(36282);
    let dest = root.join("out.geojson");
    let export = |layer| Call::command("share.exportLayer", json!({"layer": layer, "path": dest}));
    let protected_call = export("Protected");
    let outside = outside_agent(AssistantAccess::Full);
    pending(&s, &outside, &protected_call);
    assert!(matches!(s.review(&outside, &export("Ordinary")), Outcome::Allowed));
    assert!(!pending(&s, &full, &protected_call).review().remember);
    assert!(s.run_scoped(full.clone(), &protected_call).is_err());
    assert!(!dest.exists());
    let view = Call::adapter("view_map", Effects::NONE, json!({}));
    let snapshot = Call::adapter("snapshot", Effects::NONE.with(crate::policy::Effect::Files), json!({"save_path":dest}));
    assert!(matches!(s.review(&outside, &view), Outcome::Allowed));
    assert!(matches!(s.review(&outside, &snapshot), Outcome::Allowed));
    let allowed = export("Ordinary");
    assert!(matches!(s.review(&full, &allowed), Outcome::Allowed));
    s.run_scoped(full.clone(), &allowed).unwrap();
    assert!(std::fs::metadata(&dest).unwrap().len() > 0);
    std::fs::remove_file(&dest).unwrap();

    // Loading all retains file provenance as a record, but a later export uses resident rows.
    s.run("layer.loadAll", &json!({"layer":"Protected"})).unwrap();
    let held = s.map().layer_by_name("Protected").unwrap();
    assert!(!held.is_streamed());
    assert!(held.dataset.source.is_some());
    std::fs::remove_file(protected).unwrap();
    assert!(matches!(s.review(&full, &protected_call), Outcome::Allowed));
    s.run_scoped(full, &protected_call).unwrap();
    std::fs::remove_file(ordinary).unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

/// Pictures have the same layer reach as Export Map, even when drawing a window reads its source.
#[test]
fn permission_policy_images_of_open_layers_do_not_ask() {
    use rustgis_map::source::{GdalOrigin, PostgisOrigin, SourceLayer};

    let mut s = world();
    let (full, ask) = full_and_ask(3671);
    let view = Call::adapter("view_map", Effects::NONE, json!({}));
    let snapshot = Call::adapter("snapshot", Effects::NONE, json!({}));
    let connected = outside_agent(AssistantAccess::Ask);
    let allows_pictures = |s: &Session, what: &str| {
        for (scope, level) in [(&full, "Full access"), (&ask, "Ask"), (&connected, "connected Ask")] {
            for call in [&view, &snapshot] {
                assert!(matches!(s.review(scope, call), Outcome::Allowed), "{what} at {level}");
            }
        }
    };
    allows_pictures(&s, "the World Atlas sample");

    // Only the planner is exercised. Source descriptors model the reads without a database,
    // external driver or remote server.
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    let mut source = SourceLayer::default();
    source.postgis = Some(PostgisOrigin { database: "policy-db".into(), table: "public.cities".into(), crs: None, family: None });
    s.map_mut().layer_mut(cities).unwrap().source = Some(source);
    allows_pictures(&s, "a streamed database layer");

    let mut source = SourceLayer::default();
    source.gdal = Some(GdalOrigin { path: "cities.gdb".into(), layer: "cities".into(), crs: None, family: None });
    s.map_mut().layer_mut(cities).unwrap().source = Some(source);
    allows_pictures(&s, "a GDAL-read layer");
    s.map_mut().layer_mut(cities).unwrap().source = None;

    s.run("layer.addDataBytes", &json!({"fileName":"scene.tif","data":two_class_b64()})).unwrap();
    let scene = s.map().layer_by_name("scene").unwrap().id;
    let raster = s.map_mut().layer_mut(scene).unwrap().raster.as_mut().unwrap();
    raster.tiled = true;
    raster.path = Some("scene.tif".into());
    allows_pictures(&s, "a local in-place raster");

    let raster = s.map_mut().layer_mut(scene).unwrap().raster.as_mut().unwrap();
    raster.tiled = false;
    raster.in_place = true;
    raster.path = Some("https://example.invalid/scene.tif".into());
    allows_pictures(&s, "a remote in-place raster");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_snapshot_checks_the_save_destination() {
    use rustgis_map::{TileKind, TileLayer};

    if isolate_process_test("tests::permission_policy::permission_policy_snapshot_checks_the_save_destination") {
        return;
    }
    let (mut s, root) = saved_in_a_folder("snapshot");
    let plugins = root.join("project/plugins");
    std::fs::create_dir_all(&plugins).unwrap();
    rustgis_plugins::store::set_dir(Some(plugins.clone()));
    let (full, ask) = full_and_ask(3671);
    let folder = ask.with_access(AssistantAccess::ProjectFolder);
    let snapshot = |path: &std::path::Path| Call::adapter("snapshot", Effects::NONE, json!({"save_path":path}));
    let protected = snapshot(&plugins.join("snapshot.png"));
    assert!(!pending(&s, &full, &protected).review().remember);

    let outside = snapshot(&root.join("snapshot.png"));
    pending(&s, &folder, &outside);
    assert!(matches!(s.review(&full, &outside), Outcome::Allowed));

    // Binding the destination must not hide a tile file whose reach is unbound.
    s.map_mut().tiles.push(TileLayer::new("Local tiles", TileKind::MbTiles, "tiles.mbtiles"));
    assert!(!pending(&s, &full, &outside).review().remember);
    std::fs::remove_dir_all(root).unwrap();
}

/// What full access still asks about, never remembered: installs, sign-ins and saved credentials,
/// app settings and replacing the project, also as a line of a script or a step of a task.
#[test]
fn permission_policy_assistant_full_access_still_asks() {
    let mut s = world();
    let (full, _) = full_and_ask(35682);
    let calls = [
        ("plugin.install", json!({"path": temp_path("plugin.zip")})),
        ("plugin.installFromRegistry", json!({"id":"somebody/plugin"})),
        ("plugin.enable", json!({"id":"somebody/plugin"})),
        ("plugin.uninstall", json!({"id":"somebody/plugin"})),
        ("plugin.prepare", json!({"id":"somebody/plugin"})),
        ("gp.installGeolibre", Value::Null),
        ("gp.setGeolibre", json!({"path":"geolibre"})),
        ("connection.list", Value::Null),
        ("connection.readSde", json!({"path": temp_path("office.sde")})),
        ("connection.new", json!({"kind":"wms","address":"https://example.com/wms"})),
        ("connection.login", json!({"id":"office","password":"hunter2"})),
        ("connection.forgetPassword", json!({"id":"office"})),
        ("arcgis.signOut", Value::Null),
        ("earthdata.login", json!({"token":"abc","remember":true})),
        ("copernicus.logout", Value::Null),
        ("s3.connect", json!({"name":"mine"})),
        ("s3.list", json!({"connection":"mine","bucket":"data"})),
        ("pg.connect", json!({"database":"host=localhost dbname=gis"})),
        ("extension.disable", json!({"id":"assistant"})),
        ("sql.query", json!({"sql":"SELECT 1"})),
        ("layer.addSql", json!({"sql":"SELECT 1", "database":"ordinary.duckdb"})),
        ("project.log", Value::Null),
        ("project.exportLog", json!({"path": temp_path("session.csv")})),
        ("project.logCommands", json!({"on":false})),
        ("raster.setDefaultStyle", json!({"reset":true})),
        ("sources.save", json!({"kind":"file","address":"cities.csv"})),
        ("project.new", Value::Null),
        ("project.open", json!({"path": temp_path("other.rgis")})),
    ];
    let steps = s.undo_depth();
    let outside = outside_agent(AssistantAccess::Full);
    for (id, params) in calls {
        let direct = Call::command(id, params.clone());
        let line = if params.is_null() { id.to_string() } else { format!("{id} {params}") };
        let in_script = Call::command("script.run", json!({ "script": line }));
        for call in [direct, Call::script(&line), in_script] {
            let asked = pending(&s, &full, &call);
            assert!(!pending(&s, &outside, &call).review().remember, "{id}");
            assert!(!asked.review().remember, "{id}");
            let why = if id.starts_with("project.new") || id == "project.open" {
                "replaces the open project"
            } else {
                "needs approval at Full access"
            };
            assert!(asked.review().why.contains(why), "{id}: {}", asked.review().why);
            assert!(s.run_scoped(full.clone(), &call).is_err(), "{id} ran without its approval");
        }
    }
    s.run("task.new", &json!({"name":"Sign out","steps":[{"title":"Out","command":"arcgis.signOut","params":{}}]})).unwrap();
    pending(&s, &full, &Call::command("task.run", json!({"task":"Sign out"})));
    assert_eq!(s.undo_depth(), steps + 1, "only the task's own creation");
}

/// Every `Reserved` command asks under full access unless it is one of these, so a new one asks
/// until someone decides otherwise. External runners nobody reviewed stay refused.
#[test]
fn permission_policy_assistant_full_access_reserved_commands() {
    let mut s = world();
    #[cfg(not(target_arch = "wasm32"))]
    {
        s.leave_downloads = true;
    }
    let (full, ask) = full_and_ask(35683);
    let mut runs = Vec::new();
    for spec in crate::cmd::all() {
        if !spec.effects.contains(crate::policy::Effect::Reserved) {
            continue;
        }
        let call = Call::command(spec.id, Value::Null);
        assert!(!matches!(s.review(&ask, &call), Outcome::Allowed), "{}", spec.id);
        if matches!(s.review(&full, &call), Outcome::Allowed) {
            runs.push(spec.id);
        }
    }
    runs.sort_unstable();
    assert_eq!(
        runs,
        [
            #[cfg(target_arch = "wasm32")]
            "gpkg.saveEdits",
            #[cfg(target_arch = "wasm32")]
            "layer.addDownload",
            #[cfg(target_arch = "wasm32")]
            "model.new",
            "model.save",
            #[cfg(target_arch = "wasm32")]
            "pg.saveEdits",
            "plugin.list",
            "plugin.panel",
            #[cfg(target_arch = "wasm32")]
            "plugin.registry",
        ]
    );
    s.registry.commands.push(crate::CommandSpec::new("test.unreviewed", "Unreviewed", "Test", |_, _| Ok(Value::Null)));
    assert!(matches!(s.review(&full, &Call::command("test.unreviewed", Value::Null)), Outcome::Refused(_)));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_assistant_full_access_asks_about_unbound_file_operations() {
    let mut s = world();
    s.registry.commands.push(
        crate::CommandSpec::new("test.fileLeaves", "File leaves", "Test", |_, _| Ok(Value::Null))
            .params(r#"{"path"?: path, "title"?: text}"#)
            .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .view(),
    );
    let (full, _) = full_and_ask(35688);
    let outside = outside_agent(AssistantAccess::Full);
    let ordinary = std::env::temp_dir().join("rustgis-policy-fixture.png");
    for params in [Value::Null, json!({"path":ordinary,"title":"/tmp/report"})] {
        let call = Call::command("test.fileLeaves", params);
        assert!(!pending(&s, &outside, &call).review().remember);
        assert!(!pending(&s, &full, &call).review().remember);
        assert!(s.run_scoped(full.clone(), &call).is_err());
    }
}

/// Full access runs ordinary layout edits. Protected picture paths are refused and legends that
/// can read streamed sources still ask.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_full_access_adds_and_changes_layout_elements() {
    if isolate_process_test("tests::permission_policy::permission_policy_full_access_adds_and_changes_layout_elements") {
        return;
    }
    let mut s = world();
    s.run("layout.new", &json!({"name":"Poster","template":"blank"})).unwrap();
    s.run("layout.addFrame", &json!({})).unwrap();
    let full = outside_agent(AssistantAccess::Full);
    let text =
        s.run_scoped(full.clone(), &Call::command("layout.addElement", json!({"kind":"text","text":"Title","x":10,"y":10}))).unwrap();
    let id = text["element"].as_u64().unwrap();
    s.run_scoped(full.clone(), &Call::command("layout.update", json!({"element":id,"x":20}))).unwrap();
    let legend = s.run_scoped(full.clone(), &Call::command("layout.addElement", json!({"kind":"legend"}))).unwrap();
    s.run_scoped(full.clone(), &Call::command("layout.update", json!({"element":legend["element"],"columns":2}))).unwrap();
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated/data");
    let picture = json!({"kind":"picture","path":data.join("picture.png"),"x":10,"y":40,"w":20,"h":20});
    pending(&s, &outside_agent(AssistantAccess::Ask), &Call::command("layout.addElement", picture.clone()));
    let picture = s.run_scoped(full.clone(), &Call::command("layout.addElement", picture)).unwrap();
    let swap = json!({"element":picture["element"],"path":data.join("picture.png")});
    s.run_scoped(full.clone(), &Call::command("layout.update", swap)).unwrap();
    let protected = std::env::temp_dir().join(format!("rustgis-layout-protected-{}", std::process::id()));
    std::fs::create_dir(&protected).unwrap();
    rustgis_plugins::store::set_dir(Some(protected.clone()));
    std::fs::copy(data.join("picture.png"), protected.join("picture.png")).unwrap();
    let swap = json!({"element":picture["element"],"path":protected.join("picture.png")});
    let error = s.run_scoped(full.clone(), &Call::command("layout.update", swap)).unwrap_err();
    assert!(error.contains("picture.png is in, or links into, RustGIS's own settings"), "{error}");
    let error = s
        .run_scoped(full.clone(), &Call::command("layout.addElement", json!({"kind":"picture","path":protected.join("picture.png")})))
        .unwrap_err();
    assert!(error.contains("picture.png is in, or links into, RustGIS's own settings"), "{error}");
    std::fs::remove_dir_all(protected).unwrap();

    let path = grid_fgb("layout-policy", 4);
    s.run("layer.addData", &json!({"path":path,"stream":true})).unwrap();
    pending(&s, &full, &Call::command("layout.addElement", json!({"kind":"legend","columns":2})));
    pending(&s, &full, &Call::command("layout.update", json!({"element":legend["element"],"columns":3})));
    drop(s);
    std::fs::remove_file(path).unwrap();
}

/// Full access exports a layout, and a map, whose maps' files can all be listed: held in memory, or
/// read in place from files on this computer. Ask still asks, a file in RustGIS's own settings is
/// refused whether it is read or written, and a layer read from elsewhere still asks.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_full_access_exports_a_layout() {
    if isolate_process_test("tests::permission_policy::permission_policy_full_access_exports_a_layout") {
        return;
    }
    let folder = std::path::PathBuf::from(temp_path(&format!("policy-layout-export-{}", std::process::id())));
    let protected = folder.join("settings");
    std::fs::create_dir_all(&protected).unwrap();
    let full = outside_agent(AssistantAccess::Full);
    let exports = |at: &std::path::Path| {
        [
            Call::command("layout.export", json!({"path": at.join("page.png"), "dpi": 36})),
            Call::command("layout.export", json!({"path": at.join("page.pdf"), "dpi": 36})),
            Call::command("share.exportMap", json!({"path": at.join("map.png"), "width": 64, "height": 48})),
        ]
    };
    let runs = |s: &mut Session, what: &str| {
        for call in exports(&folder) {
            let path = std::path::PathBuf::from(
                s.run_scoped(full.clone(), &call).unwrap_or_else(|e| panic!("{what}: {e}"))["path"].as_str().unwrap(),
            );
            assert!(path.is_file(), "{what}: {path:?}");
            std::fs::remove_file(path).unwrap();
        }
    };

    // Held in memory, vector and raster.
    let mut s = super::with_raster();
    // Once the sample session has set the tests' own.
    rustgis_plugins::store::set_dir(Some(protected.clone()));
    s.run("layout.new", &json!({"page": "a5", "template": "map"})).unwrap();
    runs(&mut s, "in memory");
    for call in exports(&folder) {
        pending(&s, &outside_agent(AssistantAccess::Ask), &call);
    }
    for call in exports(&protected) {
        let error = s.run_scoped(full.clone(), &call).unwrap_err();
        assert!(error.contains("is in, or links into, RustGIS's own settings"), "{error}");
    }

    // Read in place from files.
    let _held = super::tiled_files::HeldWhole::at(1_000_000);
    let tiled = super::tiled_files::checkerboard(&folder);
    let streamed = grid_fgb("policy-layout-export", 4);
    s.run("layer.addData", &json!({"path": tiled, "name": "Tiled"})).unwrap();
    s.run("layer.addData", &json!({"path": streamed, "stream": true, "name": "Streamed"})).unwrap();
    assert!(s.map().layer_by_name("Tiled").unwrap().raster.as_ref().unwrap().tiled);
    assert!(s.map().layer_by_name("Streamed").unwrap().is_streamed());
    runs(&mut s, "in place");

    // One of those files in the settings, then one on the web, then tiles from a local archive.
    let refused = |s: &mut Session, what: &str| {
        for call in exports(&folder) {
            let error = s.run_scoped(full.clone(), &call).unwrap_err();
            assert!(error.contains("is in, or links into, RustGIS's own settings"), "{what}: {error}");
        }
    };
    let layer = |s: &mut Session, name: &str| s.map().layers.iter().position(|l| l.name == name).unwrap();
    let (raster, vector) = (layer(&mut s, "Tiled"), layer(&mut s, "Streamed"));
    s.map_mut().layers[raster].raster.as_mut().unwrap().path = Some(protected.join("dem.tif").display().to_string());
    std::fs::copy(&tiled, protected.join("dem.tif")).unwrap();
    refused(&mut s, "raster");
    s.map_mut().layers[raster].raster.as_mut().unwrap().path = Some(tiled.clone());
    std::fs::copy(&streamed, protected.join("grid.fgb")).unwrap();
    s.map_mut().layers[vector].source.as_mut().unwrap().path = Some(protected.join("grid.fgb").display().to_string());
    refused(&mut s, "vector");
    s.map_mut().layers[vector].source.as_mut().unwrap().path = Some("https://layers.invalid/grid.fgb".into());
    for call in exports(&folder) {
        pending(&s, &full, &call);
    }
    s.map_mut().layers[vector].source.as_mut().unwrap().path = Some(streamed.display().to_string());
    s.map_mut().tiles.push(rustgis_map::TileLayer::new(
        "Archive",
        rustgis_map::TileKind::MbTiles,
        folder.join("tiles.mbtiles").display().to_string(),
    ));
    for call in exports(&folder) {
        pending(&s, &full, &call);
    }
    // Hidden, the archive isn't drawn, and the exports run; but a map export would still read it
    // for the view it was added with, if that is awaited, whatever other tiles the map draws.
    let hidden = s.map_mut().tiles.last_mut().unwrap();
    hidden.visible = false;
    let hidden = hidden.clone();
    let upload = rustgis_map::TileLayer::new("Upload", rustgis_map::TileKind::MbTiles, format!("{}none", rustgis_map::tiles::UPLOAD));
    s.map_mut().tiles.push(upload);
    let [png, pdf, map] = exports(&folder);
    s.style_view = Some((hidden, s.map().camera, s.map().instance_id()));
    pending(&s, &full, &map);
    for call in [png, pdf] {
        assert!(matches!(s.review(&full, &call), Outcome::Allowed));
    }
    s.style_view = None;
    assert!(matches!(s.review(&full, &map), Outcome::Allowed), "nothing awaited");
    s.map_mut().tiles.pop();
    runs(&mut s, "a hidden archive");
    drop(s);
    std::fs::remove_file(streamed).unwrap();
    std::fs::remove_dir_all(folder).unwrap();
}

/// A north arrow's SVG file is bound as a picture's file is (#4308): one in RustGIS's own settings
/// is refused at Full access, on add and on update.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_full_access_refuses_a_north_arrow_svg_in_the_settings() {
    if isolate_process_test("tests::permission_policy::permission_policy_full_access_refuses_a_north_arrow_svg_in_the_settings") {
        return;
    }
    let mut s = world();
    s.run("layout.new", &json!({"name":"Poster","template":"blank"})).unwrap();
    s.run("layout.addFrame", &json!({})).unwrap();
    let full = outside_agent(AssistantAccess::Full);
    let arrow = s.run_scoped(full.clone(), &Call::command("layout.addElement", json!({"kind":"northArrow"}))).unwrap();
    let protected = std::env::temp_dir().join(format!("rustgis-north-protected-{}", std::process::id()));
    std::fs::create_dir(&protected).unwrap();
    // Removed when the test ends, a failed assertion too.
    struct Gone(std::path::PathBuf);
    impl Drop for Gone {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }
    let _gone = Gone(protected.clone());
    rustgis_plugins::store::set_dir(Some(protected.clone()));
    std::fs::write(
        protected.join("n.svg"),
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10"/></svg>"#,
    )
    .unwrap();
    let said = "n.svg is in, or links into, RustGIS's own settings";
    let error = s
        .run_scoped(full.clone(), &Call::command("layout.addElement", json!({"kind":"northArrow","path":protected.join("n.svg")})))
        .unwrap_err();
    assert!(error.contains(said), "{error}");
    let error = s
        .run_scoped(full, &Call::command("layout.update", json!({"element":arrow["element"],"path":protected.join("n.svg")})))
        .unwrap_err();
    assert!(error.contains(said), "{error}");
}

/// A scoped run (the Assistant, a plugin) that stops at a north arrow's blank `path` names an SVG
/// file, as the command's own refusal does, not a picture's PNG or JPEG.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_names_an_svg_when_a_north_arrow_path_is_refused() {
    let mut s = world();
    s.run("layout.new", &json!({"name":"Poster","template":"blank"})).unwrap();
    s.run("layout.addFrame", &json!({})).unwrap();
    let full = outside_agent(AssistantAccess::Full);
    let arrow = s.run_scoped(full.clone(), &Call::command("layout.addElement", json!({"kind":"northArrow"}))).unwrap();
    let error = s.run_scoped(full.clone(), &Call::command("layout.addElement", json!({"kind":"northArrow","path":" "}))).unwrap_err();
    assert!(error.contains("an SVG file") && !error.contains("PNG"), "{error}");
    let error = s.run_scoped(full, &Call::command("layout.update", json!({"element":arrow["element"],"path":" "}))).unwrap_err();
    assert!(error.contains("an SVG file") && !error.contains("PNG"), "{error}");
}

/// A local GeoTIFF and a new project file run at Full access, in the review the assistant's and the
/// relay's cards come from as in the run; what still asks is refused with its step, the file that
/// held it back and the way out (#3985).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_full_access_reviews_and_runs_local_rasters_and_saves_alike() {
    let mut s = world();
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated/data");
    let dir = std::env::temp_dir().join(format!("rustgis-policy-3985-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (dem, gpkg) = (dir.join("dem.tif"), dir.join("sample.gpkg"));
    std::fs::copy(data.join("dem.tif"), &dem).unwrap();
    std::fs::copy(data.join("sample.gpkg"), &gpkg).unwrap();
    std::fs::write(
        dir.join("dem.tfw"),
        "1
0
0
-1
0
0
",
    )
    .unwrap();
    let (full, _) = full_and_ask(39851);
    for scope in [full, outside_agent(AssistantAccess::Full)] {
        let calls = [
            ("layer.addData", json!({"path": dem, "qgisStyle": false})),
            ("project.saveAs", json!({"path": dir.join("new.rgis")})),
            ("project.save", Value::Null),
        ];
        for (id, params) in calls {
            let call = Call::command(id, params);
            // Reviewed with nothing pushed, as the assistant and the relay review a call.
            assert!(matches!(s.review(&scope, &call), Outcome::Allowed), "{id}");
            s.run_scoped(scope.clone(), &call).unwrap();
        }
        // The QGIS style beside a file is one of the files listed, so an add that may read one
        // runs too, as does a Shapefile with its parts.
        let shp = dir.join("cities.shp");
        if !shp.exists() {
            s.run("share.exportLayer", &json!({"layer": "Cities", "path": shp})).unwrap();
        }
        for path in [&gpkg, &shp] {
            let call = Call::command("layer.addData", json!({"path": path}));
            assert!(matches!(s.review(&scope, &call), Outcome::Allowed), "{}", path.display());
            s.run_scoped(scope.clone(), &call).unwrap();
        }
        // A script's line that asks is named, with its reason.
        let tab = dir.join("roads.tab");
        std::fs::write(&tab, b"").unwrap();
        let script = Call::script(&format!("layer.addData {}", json!({"path": tab})));
        let error = s.run_scoped(scope.clone(), &script).unwrap_err();
        assert!(error.starts_with("[error.approval-required] line 1: 'layer.addData' was not run: RustGIS can't list"), "{error}");
        // A format whose files RustGIS can't list asks with or without a style: the refusal
        // doesn't suggest "qgisStyle": false, which wouldn't let it run.
        for params in [json!({"path": tab}), json!({"path": tab, "qgisStyle": false})] {
            let error = s.run_scoped(scope.clone(), &Call::command("layer.addData", params)).unwrap_err();
            assert!(
                error.contains("RustGIS can't list every file it would read or write before it runs") && !error.contains("qgisStyle"),
                "{error}"
            );
        }
        // A save whose file can't be told absent (a path under a file: not a folder, not "not
        // found") counts as one there, and asks. Windows reports such a path as not found.
        #[cfg(unix)]
        {
            let unclear = dir.join("new.rgis").join("inner.rgis");
            let error = std::fs::symlink_metadata(&unclear).unwrap_err();
            assert_ne!(error.kind(), std::io::ErrorKind::NotFound, "{error}");
            let call = Call::command("project.saveAs", json!({"path": unclear}));
            assert!(matches!(s.review(&scope, &call), Outcome::NeedsApproval(_)));
        }
        // A save whose file can't be resolved isn't said to be in RustGIS's own folders.
        #[cfg(unix)]
        let unresolved = dir.join("new.rgis").join("inner.rgis");
        #[cfg(windows)]
        let unresolved = dir.join("bad<name.rgis");
        #[cfg(any(unix, windows))]
        {
            let error = s.run_scoped(scope.clone(), &Call::command("project.saveAs", json!({"path": unresolved}))).unwrap_err();
            assert!(error.contains("RustGIS couldn't resolve ") && !error.contains("is in, or links into"), "{error}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// At Full access a save writes a new file or the open project's own, as `rustgis-cli run --save`
/// does; one over another existing file asks, and each caller's refusal names its own way out.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_full_access_save_over_another_file_asks() {
    let mut s = world();
    let dir = std::env::temp_dir().join(format!("rustgis-policy-3985-over-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let other = dir.join("someone-else.rgis");
    std::fs::write(&other, "{}").unwrap();
    let (assistant, ask) = full_and_ask(39852);
    let standalone = Scope::agent(AgentAccess::Level(AssistantAccess::Full), false, "stdio", None, Arc::new(Live(AtomicBool::new(true))));
    let over = Call::command("project.saveAs", json!({"path": other}));
    for (scope, way_out) in [
        (&standalone, "save to a new file, or run it in the RustGIS app or with rustgis-cli run. This call can't ask for your approval"),
        (&assistant, "save to a new file, or run it yourself in RustGIS. This call can't ask for your approval"),
    ] {
        assert!(matches!(s.review(scope, &over), Outcome::NeedsApproval(_)));
        let error = s.run_scoped(scope.clone(), &over).unwrap_err();
        assert!(
            error.starts_with("[error.approval-required] 'project.saveAs' was not run: ")
                && error.contains("someone-else.rgis already exists and isn't the open project's file; ")
                && error.ends_with(way_out),
            "{error}"
        );
    }
    assert_eq!(std::fs::read_to_string(&other).unwrap(), "{}");
    // The file named is the one the save would replace, `.rgis` added; below Full access a new
    // file asks too, so the refusal says what runs it.
    let standalone_ask =
        Scope::agent(AgentAccess::Level(AssistantAccess::Ask), false, "stdio", None, Arc::new(Live(AtomicBool::new(true))));
    let bare = Call::command("project.saveAs", json!({"path": dir.join("someone-else")}));
    let error = s.run_scoped(standalone.clone(), &bare).unwrap_err();
    assert!(error.contains("someone-else.rgis already exists and isn't the open project's file; save to a new file"), "{error}");
    assert!(!error.contains("--access full"), "{error}");
    // A name a project can't be saved under is refused as such, at every level, whether or not a
    // file is there: no higher level runs it (#4044).
    let below_full = "it reads or writes files on this computer, and this caller's access level asks you first; run it in the RustGIS app or with rustgis-cli run, or see whether --access full runs it";
    let shp = dir.join("atlas.shp");
    std::fs::write(&shp, "").unwrap();
    let (save_shp, missing_shp) =
        (Call::command("project.saveAs", json!({"path": shp})), Call::command("project.saveAs", json!({"path": dir.join("missing.shp")})));
    assert!(matches!(s.review(&standalone, &missing_shp), Outcome::NeedsApproval(_)));
    for scope in [&standalone, &standalone_ask] {
        let there = s.run_scoped(scope.clone(), &save_shp).unwrap_err();
        assert_eq!(there, s.run_scoped(scope.clone(), &missing_shp).unwrap_err());
        assert!(there.contains("was not run: a project saves to a .rgis file, not a .shp one.") && !there.contains("exists"), "{there}");
        assert!(!there.contains("asks you first"), "{there}");
        assert_eq!(rustgis_data::error::ErrorCode::from_message(&there), None, "the save input refusal keeps its own cause: {there}");
    }
    assert_eq!(std::fs::read_to_string(&shp).unwrap(), "");
    assert!(!dir.join("missing.shp").exists());
    // Below Full access every save asks, and the refusal doesn't say whether the file exists: a
    // caller that can't read files learns nothing about them from it.
    let absent = Call::command("project.saveAs", json!({"path": dir.join("nobody")}));
    let below = |s: &mut Session, call: &Call| s.run_scoped(standalone_ask.clone(), call).unwrap_err();
    let (there, not_there) = (below(&mut s, &bare), below(&mut s, &absent));
    assert_eq!(there.replace("someone-else", "nobody"), not_there.message());
    assert!(there.contains(below_full) && !there.contains("exists"), "{there}");
    // A caller that may not save at all is refused as such, with no setting that runs it, and
    // learns nothing about the file either.
    let refuse = Scope::agent(AgentAccess::Refuse, false, "stdio-refuse", None, Arc::new(Live(AtomicBool::new(true))));
    for scope in [Scope::peer(), refuse] {
        let (there, not_there) = (s.run_scoped(scope.clone(), &bare).unwrap_err(), s.run_scoped(scope, &absent).unwrap_err());
        assert_eq!(there.replace("someone-else", "nobody"), not_there.message());
        assert!(!there.contains("exists") && !there.contains("asks you first") && !there.contains("Full access runs it"), "{there}");
    }
    // A save with nowhere to go gives the save's own reason, naming the command that has one, and
    // claims no file exists; below Full access too, since no level runs it (#4044).
    let unsaved = Call::command("project.save", json!({}));
    for scope in [&standalone, &standalone_ask] {
        let error = s.run_scoped(scope.clone(), &unsaved).unwrap_err();
        assert_eq!(
            rustgis_data::error::ErrorCode::from_message(&error),
            Some(rustgis_data::error::ErrorCode::ProjectPathRequired),
            "{error}"
        );
        assert!(
            error.contains("was not run: this project hasn't been saved yet; use Save As (project.saveAs with a path).")
                && !error.contains("already exists")
                && !error.contains("--access full"),
            "{error}"
        );
    }
    // Below Full access a step Full access may still ask for isn't promised to run there.
    let shp = dir.join("roads.shp");
    std::fs::write(&shp, "").unwrap();
    let error =
        s.run_scoped(standalone_ask.clone(), &Call::command("layer.addData", json!({"path": shp, "qgisStyle": false}))).unwrap_err();
    assert!(
        error.contains("asks you first; run it in the RustGIS app or with rustgis-cli run, or see whether --access full runs it")
            && !error.contains("runs it at --access full"),
        "{error}"
    );
    // A connection step that is also reserved says what it is: a saved connection.
    let error = s
        .run_scoped(assistant.clone(), &Call::command("connection.new", json!({"kind": "csw", "address": "https://example.invalid/csw"})))
        .unwrap_err();
    assert!(error.contains("saved connections, sign-ins or keys") && !error.contains("reserved"), "{error}");
    // A command whose reserved part Full access runs is held by its files, and says so.
    let error = s.run_scoped(assistant.clone(), &Call::command("plugin.registry", json!({}))).unwrap_err();
    assert!(error.contains("RustGIS can't list every file it would read or write") && !error.contains("reserved"), "{error}");
    // A stored project file that can't be checked against the open project's isn't called unsaved.
    #[cfg(unix)]
    {
        let link = dir.join("gone.rgis");
        std::os::unix::fs::symlink(dir.join("nowhere.rgis"), &link).unwrap();
        // A name a project can't take is refused as such, a broken link there or not (#4044).
        let shp_link = dir.join("broken.shp");
        std::os::unix::fs::symlink(dir.join("nowhere.shp"), &shp_link).unwrap();
        let error = s.run_scoped(standalone.clone(), &Call::command("project.saveAs", json!({"path": shp_link}))).unwrap_err();
        assert!(error.contains("a project saves to a .rgis file, not a .shp one.") && !error.contains("couldn't resolve"), "{error}");
        let mut stored = world();
        stored.path = Some(link);
        let error = stored.run_scoped(standalone.clone(), &Call::command("project.save", json!({}))).unwrap_err();
        assert!(
            error.contains("couldn't resolve ") && error.contains("gone.rgis to check it") && !error.contains("hasn't been saved"),
            "{error}"
        );
    }
    // A refusal for something other than files names the way out too.
    let error = s.run_scoped(assistant.clone(), &Call::command("plugin.install", json!({"path": dir.join("plugin.zip")}))).unwrap_err();
    assert!(
        error.contains("it is reserved to you") && error.ends_with("run it yourself in RustGIS. This call can't ask for your approval"),
        "{error}"
    );
    // Below Full access, the way out is the caller's own setting.
    let mine = dir.join("mine.rgis");
    let new = Call::command("project.saveAs", json!({"path": mine}));
    let error = s.run_scoped(ask, &new).unwrap_err();
    assert!(
        error.contains("asks you first; run it yourself in RustGIS, or see whether the assistant's Full access runs it")
            && !error.contains("rustgis-cli"),
        "{error}"
    );
    let error = s.run_scoped(standalone_ask, &new).unwrap_err();
    assert!(error.contains(below_full), "{error}");
    // The open project's own file is saved again.
    s.run_scoped(standalone.clone(), &new).unwrap();
    s.run_scoped(standalone, &new).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A project whose stored file name isn't UTF-8 is saved again without a panic.
#[cfg(any(unix, windows))]
#[test]
fn permission_policy_save_to_a_non_utf8_project_path_does_not_panic() {
    #[cfg(unix)]
    let name = <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(b"map-\xff.rgis".to_vec());
    #[cfg(windows)]
    let name = <std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide(&[0x6d, 0xD800, 0x2e, 0x72, 0x67, 0x69, 0x73]);
    let mut s = world();
    s.path = Some(std::env::temp_dir().join(format!("rustgis-policy-3985-utf8-{}", std::process::id())).join(name));
    let standalone = Scope::agent(AgentAccess::Level(AssistantAccess::Full), false, "stdio", None, Arc::new(Live(AtomicBool::new(true))));
    assert!(matches!(s.review(&standalone, &Call::command("project.save", json!({}))), Outcome::Allowed));
}

/// A save into RustGIS's own plugin folder still asks at Full access, and the refusal names it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_full_access_refusal_names_a_protected_file() {
    if isolate_process_test("tests::permission_policy::permission_policy_full_access_refusal_names_a_protected_file") {
        return;
    }
    let mut s = world();
    let protected = rustgis_plugins::store::dir().unwrap();
    std::fs::create_dir_all(&protected).unwrap();
    let path = protected.join("project.rgis");
    let error = s.run_scoped(outside_agent(AssistantAccess::Full), &Call::command("project.saveAs", json!({"path": path}))).unwrap_err();
    assert!(!path.exists());
    assert!(
        error.starts_with("[error.approval-required] 'project.saveAs' was not run: ")
            && error.contains("project.rgis is in, or links into, RustGIS's own settings, data or plugin folders"),
        "{error}"
    );
    // A file already there gets the same refusal: Full access learns nothing of what is in them.
    let there = protected.join("there.rgis");
    std::fs::write(&there, "{}").unwrap();
    let error = s.run_scoped(outside_agent(AssistantAccess::Full), &Call::command("project.saveAs", json!({"path": there}))).unwrap_err();
    assert!(error.contains("there.rgis is in, or links into, RustGIS's own settings") && !error.contains("exists"), "{error}");
    // A name a project can't take is refused as such there too, as anywhere else (#4044).
    let error = s
        .run_scoped(outside_agent(AssistantAccess::Full), &Call::command("project.saveAs", json!({"path": protected.join("atlas.shp")})))
        .unwrap_err();
    assert!(error.contains("was not run: a project saves to a .rgis file, not a .shp one.") && !error.contains("links into"), "{error}");
    // A raster there isn't offered "qgisStyle": false, which would still be refused.
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated/data");
    let dem = protected.join("dem.tif");
    std::fs::copy(data.join("dem.tif"), &dem).unwrap();
    let error = s.run_scoped(outside_agent(AssistantAccess::Full), &Call::command("layer.addData", json!({"path": dem}))).unwrap_err();
    assert!(error.contains("dem.tif is in, or links into, RustGIS's own settings") && !error.contains("qgisStyle"), "{error}");
    // Adding a file there is refused alike whether or not it is there.
    std::fs::write(protected.join("there.geojson"), r#"{"type":"FeatureCollection","features":[]}"#).unwrap();
    let add = |s: &mut Session, name: &str| {
        let call = Call::command("layer.addData", json!({"path": protected.join(name), "qgisStyle": false}));
        s.run_scoped(outside_agent(AssistantAccess::Full), &call).unwrap_err()
    };
    let (found, missing) = (add(&mut s, "there.geojson"), add(&mut s, "absent.geojson"));
    assert_eq!(found.replace("there", "absent"), missing.message());
    assert!(found.contains("there.geojson is in, or links into, RustGIS's own settings"), "{found}");
    assert_eq!(std::fs::read_to_string(&there).unwrap(), "{}");
    // A Shapefile's part, or the QGIS style beside a file, that links into one of them is refused
    // as the file would be, each checked by itself.
    #[cfg(unix)]
    {
        let folder = TempFolder::new("protected-parts");
        let dir = &folder.0;
        let shp = dir.join("cities.shp");
        s.run("share.exportLayer", &json!({"layer": "Cities", "path": shp})).unwrap();
        let dbf = protected.join("cities.dbf");
        std::fs::copy(dir.join("cities.dbf"), &dbf).unwrap();
        std::fs::remove_file(dir.join("cities.dbf")).unwrap();
        std::os::unix::fs::symlink(&dbf, dir.join("cities.dbf")).unwrap();
        let geojson = dir.join("sites.geojson");
        std::fs::write(&geojson, r#"{"type":"FeatureCollection","features":[]}"#).unwrap();
        let qml = protected.join("sites.qml");
        std::fs::write(&qml, "<qgis/>").unwrap();
        std::os::unix::fs::symlink(&qml, dir.join("sites.qml")).unwrap();
        for (path, name) in [(&shp, "cities.shp"), (&geojson, "sites.geojson")] {
            let error =
                s.run_scoped(outside_agent(AssistantAccess::Full), &Call::command("layer.addData", json!({"path": path}))).unwrap_err();
            assert!(error.contains(&format!("a file it reads or writes with {}", dir.join(name).display())), "{error}");
        }
        // Without the style, the file beside it runs.
        let call = Call::command("layer.addData", json!({"path": geojson, "qgisStyle": false}));
        s.run_scoped(outside_agent(AssistantAccess::Full), &call).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn permission_policy_assistant_full_access_checks_protected_path_ancestors() {
    if isolate_process_test("tests::permission_policy::permission_policy_assistant_full_access_checks_protected_path_ancestors") {
        return;
    }
    let s = world();
    let protected = rustgis_plugins::store::dir().unwrap();
    let ordinary = std::env::temp_dir().join(format!("rustgis-policy-ordinary-{}", std::process::id()));
    std::fs::create_dir_all(&protected).unwrap();
    std::fs::create_dir_all(ordinary.join("maps")).unwrap();
    std::os::unix::fs::symlink(&ordinary, protected.join("assets")).unwrap();
    let (full, _) = full_and_ask(35689);
    let export = |path| Call::command("share.exportLayer", json!({"layer":"Cities","path":path}));
    let inside = export(protected.join("assets/maps/output.geojson"));
    let outside = export(ordinary.join("maps/output.geojson"));
    let agent = outside_agent(AssistantAccess::Full);
    pending(&s, &agent, &inside);
    assert!(matches!(s.review(&agent, &outside), Outcome::Allowed));
    let decision = s.review(&full, &inside);
    let ordinary_decision = s.review(&full, &outside);
    std::fs::remove_dir_all(protected).unwrap();
    std::fs::remove_dir_all(ordinary).unwrap();
    assert!(matches!(decision, Outcome::NeedsApproval(_)));
    assert!(matches!(ordinary_decision, Outcome::Allowed));
}

/// The upload destination is the data store, not the caller's source path. Full access must still
/// ask before a copy can put a file in the directory RustGIS loads plugins from.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_assistant_full_access_protects_plugin_files() {
    if isolate_process_test("tests::permission_policy::permission_policy_assistant_full_access_protects_plugin_files") {
        return;
    }
    let mut s = world();
    let dir = rustgis_plugins::store::dir().unwrap();
    let source_dir = dir.parent().unwrap().join(format!("rustgis-policy-copy-{}", std::process::id()));
    let ordinary = source_dir.join("outputs");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&ordinary).unwrap();
    let source = source_dir.join("fixture.rgplugin");
    std::fs::write(&source, b"fixture").unwrap();
    s.run("share.dataStore", &json!({"name":"ordinary","path":ordinary})).unwrap();
    s.run("share.dataStore", &json!({"name":"protected","path":dir})).unwrap();
    let (full, ask) = full_and_ask(35684);
    let allowed = Call::command("share.upload", json!({"path":source,"store":"ordinary"}));
    assert!(matches!(s.review(&full, &allowed), Outcome::Allowed));
    s.run_scoped(full.clone(), &allowed).unwrap();
    assert_eq!(std::fs::read(ordinary.join("fixture.rgplugin")).unwrap(), b"fixture");

    let dest = dir.join("fixture.rgplugin");
    let protected = Call::command("share.upload", json!({"path":source,"store":"protected"}));
    let approval = pending(&s, &full, &protected);
    assert!(!approval.review().remember);
    assert!(s.run_scoped(full.clone(), &protected).is_err());
    assert!(!dest.exists());
    s.run_permitted(full.clone(), approval.allow(), &protected).unwrap();
    assert_eq!(std::fs::read(dest).unwrap(), b"fixture");

    for (folder, name) in [(&ordinary, "Ordinary"), (&dir, "Protected")] {
        let path = folder.join("cities.gpkg");
        s.run("share.exportLayer", &json!({"layer":"Cities","path":path})).unwrap();
        s.run("gpkg.addLayer", &json!({"path":path,"name":name})).unwrap();
    }
    for id in ["gpkg.saveEdits", "gpkg.discardEdits"] {
        let ordinary = Call::command(id, json!({"layer":"Ordinary"}));
        assert!(matches!(s.review(&full, &ordinary), Outcome::Allowed), "{id}");
        let protected = Call::command(id, json!({"layer":"Protected"}));
        pending(&s, &full, &protected);
        assert!(s.run_scoped(full.clone(), &protected).is_err(), "{id}");
    }

    let development = source_dir.join("development");
    std::fs::create_dir(&development).unwrap();
    std::fs::write(dir.join("state.json"), json!({"folders":[development]}).to_string()).unwrap();
    let development_export = Call::command("share.exportLayer", json!({"layer":"Cities","path":development.join("map.geojson")}));
    pending(&s, &full, &development_export);
    assert!(s.run_scoped(full.clone(), &development_export).is_err());

    let path = dir.join("map.geojson");
    let protected_export = Call::command("share.exportLayer", json!({"layer":"Cities","path":path}));
    let remembered = pending(&s, &ask, &protected_export).remember().unwrap();
    assert!(pending(&s, &ask, &protected_export).covered_by(&remembered));
    assert!(!pending(&s, &full, &protected_export).covered_by(&remembered));
    assert!(s.run_remembered(full.clone(), &remembered, &protected_export).is_err());
    assert!(s.run_scoped(full.clone(), &protected_export).is_err());

    #[cfg(unix)]
    {
        let external = ordinary.join("external.geojson");
        std::fs::write(&external, b"fixture").unwrap();
        std::os::unix::fs::symlink(&external, dir.join("external.rgplugin")).unwrap();
        let linked_package = Call::command("share.exportLayer", json!({"layer":"Cities","path":external}));
        pending(&s, &full, &linked_package);
        assert!(s.run_scoped(full.clone(), &linked_package).is_err());
        assert_eq!(std::fs::read(&external).unwrap(), b"fixture");

        let alias = ordinary.join("alias");
        std::os::unix::fs::symlink(&dir, &alias).unwrap();
        let alias_export = Call::command("share.exportLayer", json!({"layer":"Cities","path":alias.join("map.geojson")}));
        pending(&s, &full, &alias_export);
        assert!(s.run_scoped(full, &alias_export).is_err());
    }
    assert!(!path.exists());
    std::fs::remove_dir_all(source_dir).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

/// A QGIS style that appears beside a file after the assistant's add is reviewed (#882 piece
/// 15): Add Data lists the `.qml` beside the file whether or not one is there, so at Full access
/// and Project folder access the add runs unasked and reads a style written after its review, as
/// one of the files it listed. An add with `"qgisStyle": false` leaves a style written later unread.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_assistant_add_data_lists_a_style_before_it_appears() {
    let (mut s, root) = saved_in_a_folder("style-later");
    let data = root.join("project/data.csv");
    let (ask, _) = assistant(35691);
    let full = ask.clone().with_access(AssistantAccess::Full);
    let project = ask.with_access(AssistantAccess::ProjectFolder);
    let styled = Call::command("layer.addData", json!({"path": data}));
    let unstyled = Call::command("layer.addData", json!({"path": data, "qgisStyle": false}));
    let transparency = |s: &Session, r: &Value| s.map().layer(r["layer"].as_u64().unwrap() as u32).map(|l| l.transparency);
    // No style yet: the add that may read one runs unasked at both levels.
    for level in [&full, &project] {
        assert!(matches!(s.review(level, &styled), Outcome::Allowed));
    }
    // Reviewed while no style was there, then run after one was written: it reads the style.
    std::fs::write(root.join("project/data.qml"), r#"<qgis version="3.40.0"><layerOpacity>0.4</layerOpacity></qgis>"#).unwrap();
    let r = s.run_scoped(full.clone(), &styled).unwrap();
    assert!(r["qgisStyle"]["file"].as_str().is_some_and(|f| f.ends_with("data.qml")), "{r}");
    assert_eq!(transparency(&s, &r), Some(60.0));
    let r = s.run_scoped(project.clone(), &styled).unwrap();
    assert_eq!(transparency(&s, &r), Some(60.0));
    // With the style turned off it runs unasked and doesn't read it.
    let r = s.run_scoped(full.clone(), &unstyled).unwrap();
    assert!(r.get("qgisStyle").is_none(), "{r}");
    assert_eq!(transparency(&s, &r), Some(0.0), "an add with no style read leaves the style unread");
    // The assistant's commands run in the command, never through Add Data's read ahead (where the
    // style read is placed beside the file's): a scoped read refuses it.
    let refused = s.start_scoped_archive_read(full.clone(), &styled, None).err().unwrap();
    assert_eq!(refused, "only a command that declares a scoped read can prepare one");
    std::fs::remove_dir_all(root).unwrap();
}

/// A saved project in a folder of its own: files in it, beside it, hidden and, where links can be
/// made, linked out of it.
#[cfg(not(target_arch = "wasm32"))]
fn saved_in_a_folder(name: &str) -> (Session, std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!("rustgis-engine-folder-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (project, outside) = (root.join("project"), root.join("outside"));
    for dir in [project.join("sub"), project.join(".git"), outside.clone()] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let csv = "name,lon,lat\na,1,2\n";
    for file in ["project/data.csv", "project/sub/inner.csv", "project/parts.csv", "project/.secret.csv", "project/.git/x.csv"] {
        std::fs::write(root.join(file), csv).unwrap();
    }
    std::fs::write(outside.join("out.csv"), csv).unwrap();
    std::fs::write(project.join("refs.vrt"), "<VRTDataset/>").unwrap();
    std::fs::write(project.join("overlays.kml"), "<kml/>").unwrap();
    std::fs::write(project.join("grid.ctl"), "DSET ^../outside/grid.dat\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(outside.join("out.csv"), project.join("linked.csv")).unwrap();
        symlink(&outside, project.join("elsewhere")).unwrap();
        symlink(project.join("sub"), project.join("linked-inside")).unwrap();
        symlink(&project, root.join("project-alias")).unwrap();
        symlink(outside.join("new.geojson"), project.join("dangling.geojson")).unwrap();
        symlink(outside.join("out.csv"), project.join("parts.prj")).unwrap();
    }
    let mut s = world();
    s.run("project.saveAs", &json!({"path": project.join("atlas.rgis")})).unwrap();
    // A Shapefile and a GeoTIFF with its world file, all parts plain files in the folder.
    s.run("share.exportLayer", &json!({"layer": "Cities", "path": project.join("cities.shp")})).unwrap();
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated/data");
    std::fs::copy(data.join("dem.tif"), project.join("dem.tif")).unwrap();
    std::fs::write(project.join("dem.tfw"), "1\n0\n0\n-1\n0\n0\n").unwrap();
    (s, root)
}

/// Project folder access adds data from the saved project's folder (a Shapefile with its parts,
/// a GeoTIFF with its world file, and a file with the QGIS style beside it) and exports to new
/// files there without asking; the default still asks for each, and so does an unsaved project.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_assistant_project_folder_reads_and_creates_inside() {
    let (mut s, root) = saved_in_a_folder("inside");
    let project = root.join("project");
    assert_eq!(s.assistant_project_folder().unwrap(), project.canonicalize().unwrap());
    let (ask, _) = assistant(35690);
    let folder = ask.clone().with_access(AssistantAccess::ProjectFolder);
    let at = |name: &str| project.join(name);
    let rows = s.map().layer_by_name("Cities").unwrap().dataset.clone();
    let table = s.project.add_table(rows);
    let calls = [
        Call::command("layer.addData", json!({"path": at("data.csv"), "qgisStyle": false})),
        Call::command("info.fileLayers", json!({"path": at("data.csv")})),
        Call::command("info.fileColumns", json!({"path": at("sub/inner.csv")})),
        Call::command("share.exportLayer", json!({"layer": "Cities", "path": at("sub/new.geojson")})),
        Call::command("share.exportMap", json!({"path": at("map.png")})),
        Call::command("share.exportTable", json!({"table": table, "path": at("observations.csv")})),
        Call::script(&format!("share.exportLayer {}", json!({"layer": "Cities", "path": at("second.geojson")}))),
        // A relative path is read from the project's folder, and checked there (#3390).
        Call::command("layer.addData", json!({"path": "sub/inner.csv", "qgisStyle": false})),
        Call::command("share.exportLayer", json!({"layer": "Cities", "path": "relative.geojson"})),
        // The style beside it is one of the files listed, whether or not one is there.
        Call::command("layer.addData", json!({"path": at("data.csv")})),
        Call::command("layer.addData", json!({"path": at("cities.shp"), "name": "Folder cities"})),
        Call::command("layer.addData", json!({"path": at("cities.shp"), "name": "Linked cities", "stream": true})),
        Call::command("info.fileLayers", json!({"path": at("cities.shp")})),
        Call::command("layer.addData", json!({"path": at("dem.tif"), "name": "Folder map"})),
    ];
    let agent = outside_agent(AssistantAccess::ProjectFolder);
    for call in &calls {
        assert!(matches!(s.review(&agent, call), Outcome::Allowed));
        assert!(pending(&s, &ask, call).review().remember);
        assert!(matches!(s.review(&folder, call), Outcome::Allowed));
        s.run_scoped(folder.clone(), call).unwrap();
    }
    for made in ["sub/new.geojson", "map.png", "observations.csv", "second.geojson", "relative.geojson"] {
        assert!(at(made).is_file(), "{made}");
    }
    for added in ["Folder cities", "Linked cities", "Folder map"] {
        assert!(s.map().layer_by_name(added).is_some(), "{added}");
    }
    // What was just made is there now: writing it again is overwriting.
    pending(&s, &folder, &calls[3]);
    // A map with a layer read in place opens its file again as it is drawn, and asks.
    assert!(s.map().layer_by_name("Linked cities").unwrap().is_streamed());
    pending(&s, &folder, &Call::command("share.exportMap", json!({"path": at("again.png")})));
    // The same session with no file of its own has no folder.
    let mut unsaved = world();
    assert_eq!(unsaved.assistant_project_folder(), Err(crate::policy::NoProjectFolder::Unsaved));
    pending(&unsaved, &folder, &calls[0]);
    assert!(unsaved.run_scoped(folder.clone(), &calls[0]).is_err());
    std::fs::remove_dir_all(root).unwrap();
}

/// Everything else still asks: elsewhere, `..`, links leading out, hidden files, files already
/// there, other formats and other commands, the internet, SQL and scripts.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_assistant_project_folder_asks_about_the_rest() {
    let (mut s, root) = saved_in_a_folder("rest");
    let project = root.join("project");
    let folder = assistant(35691).0.with_access(AssistantAccess::ProjectFolder);
    let at = |name: &str| project.join(name).display().to_string();
    let read = |path: String| Call::command("layer.addData", json!({ "path": path }));
    let write = |path: String| Call::command("share.exportLayer", json!({"layer": "Cities", "path": path}));
    #[cfg_attr(not(any(unix, windows)), expect(unused_mut, reason = "platform-specific hidden files and links"))]
    let mut calls = vec![
        // Relative paths are read from the project's folder (#3390): one leading out of it asks.
        Call::command("layer.addData", json!({"path": "../outside/out.csv", "qgisStyle": false})),
        write("../outside/new.geojson".into()),
        read(at("sub/../data.csv")),
        read(at("../outside/out.csv")),
        read(root.join("outside/out.csv").display().to_string()),
        // A GrADS descriptor names its data file in its text, which isn't read to check it.
        read(at("grid.ctl")),
        read(at(".secret.csv")),
        read(at(".git/x.csv")),
        read(format!("{} ", at("data.csv"))),
        read(at("missing.csv")),
        read(at("refs.vrt")),
        read(at("overlays.kml")),
        read(project.display().to_string()),
        read("https://example.com/data.csv".into()),
        write(root.join("outside/new.geojson").display().to_string()),
        write(at("../outside/new.geojson")),
        write(at("data.csv")),
        // A file of the same name beside it: one of them could be a part the export writes.
        write(at("data.geojson")),
        write(at(".new.geojson")),
        write(at("nowhere/new.geojson")),
        write(at("new.txt")),
        write(at("new")),
        Call::command(
            "share.exportLayer",
            json!({"layer": "Cities", "path": at("extra.geojson"), "options": [{"output": at("../outside/extra.geojson")}]}),
        ),
        Call::command("project.save", Value::Null),
        Call::command("project.saveAs", json!({"path": at("copy.rgis")})),
        Call::command("layout.export", json!({"path": at("layout.png")})),
        Call::command("map.addTiles", json!({"url": "https://example.com/{z}/{x}/{y}.png"})),
        Call::command("sql.query", json!({"sql": format!("SELECT * FROM '{}'", at("data.csv"))})),
        Call::command("script.run", json!({"script": "select.clear"})),
        Call::script(&format!("layer.addData {}", json!({"path": root.join("outside/out.csv")}))),
    ];
    #[cfg(unix)]
    calls.extend([
        read(at("linked.csv")),
        read(at("elsewhere/out.csv")),
        read(at("linked-inside/inner.csv")),
        read(root.join("project-alias/data.csv").display().to_string()),
        // Its .prj is a link out of the folder.
        read(at("parts.csv")),
        // A Shapefile whose .dbf is a link out of the folder; a GeoTIFF whose world file is a
        // link out of it.
        read(at("linked-part.shp")),
        Call::command("info.fileLayers", json!({"path": at("linked-part.shp")})),
        read(at("linked-world.tif")),
        write(at("dangling.geojson")),
        write(at("elsewhere/new.geojson")),
    ]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        for (stem, part) in [("linked-part", "dbf"), ("linked-world", "tfw")] {
            let ext = if part == "tfw" { "tif" } else { "shp" };
            for from in std::fs::read_dir(&project).unwrap().map(|entry| entry.unwrap().path()) {
                let name = from.file_name().unwrap().to_string_lossy().into_owned();
                let original = if ext == "shp" { "cities." } else { "dem." };
                if let Some(rest) = name.strip_prefix(original) {
                    let to = project.join(format!("{stem}.{rest}"));
                    if rest != part {
                        std::fs::copy(&from, &to).unwrap();
                    } else {
                        let out = root.join("outside").join(format!("{stem}.{part}"));
                        std::fs::copy(&from, &out).unwrap();
                        symlink(&out, &to).unwrap();
                    }
                }
            }
        }
        // A hidden Shapefile.
        for part in ["shp", "shx", "dbf"] {
            std::fs::copy(project.join(format!("cities.{part}")), project.join(format!(".hidden.{part}"))).unwrap();
        }
        calls.push(read(at(".hidden.shp")));
    }
    #[cfg(windows)]
    {
        let hidden = project.join("hidden.csv");
        std::fs::write(&hidden, b"name,lon,lat\na,1,2\n").unwrap();
        assert!(std::process::Command::new("attrib").arg("+h").arg(&hidden).status().unwrap().success());
        calls.push(read(at("hidden.csv")));
    }
    s.run("layout.new", &json!({"name":"Page"})).unwrap();
    let layers = s.map().layers.len();
    let agent = outside_agent(AssistantAccess::ProjectFolder);
    for (n, call) in calls.iter().enumerate() {
        assert!(!matches!(s.review(&agent, call), Outcome::Allowed), "outside agent call {n} would run without asking");
        assert!(!matches!(s.review(&folder, call), Outcome::Allowed), "call {n} would run without asking");
        assert!(s.run_scoped(folder.clone(), call).is_err(), "call {n} ran");
    }
    assert_eq!(s.map().layers.len(), layers);
    assert!(!root.join("outside/new.geojson").exists());
    assert!(!project.join("copy.rgis").exists());
    std::fs::remove_dir_all(root).unwrap();
}

/// Project folder access refuses hard-linked files (and Shapefiles with a hard-linked sibling)
/// on both Unix and Windows (#5158), while allowing a plain single-link file in the same folder.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_assistant_project_folder_refuses_hard_links() {
    let (mut s, root) = saved_in_a_folder("hard-links");
    let (project, outside) = (root.join("project"), root.join("outside"));
    std::fs::hard_link(outside.join("out.csv"), project.join("a.csv")).unwrap();
    std::fs::write(project.join("b.csv"), "name,lon,lat\na,1,2\n").unwrap();
    for from in std::fs::read_dir(&project).unwrap().map(|entry| entry.unwrap().path()) {
        let name = from.file_name().unwrap().to_string_lossy().into_owned();
        if let Some(rest) = name.strip_prefix("cities.") {
            let to = project.join(format!("hard-part.{rest}"));
            if rest != "dbf" {
                std::fs::copy(&from, &to).unwrap();
            } else {
                let out = outside.join("hard-part.dbf");
                std::fs::copy(&from, &out).unwrap();
                std::fs::hard_link(&out, &to).unwrap();
            }
        }
    }
    let folder = assistant(51580).0.with_access(AssistantAccess::ProjectFolder);
    let agent = outside_agent(AssistantAccess::ProjectFolder);
    let read = |name: &str| Call::command("layer.addData", json!({"path": project.join(name), "qgisStyle": false}));

    for name in ["a.csv", "hard-part.shp"] {
        let call = read(name);
        assert!(!matches!(s.review(&agent, &call), Outcome::Allowed), "outside agent {name} would run without asking");
        assert!(!matches!(s.review(&folder, &call), Outcome::Allowed), "{name} would run without asking");
        assert!(s.run_scoped(folder.clone(), &call).is_err(), "{name} ran");
    }

    let plain = read("b.csv");
    assert!(matches!(s.review(&agent, &plain), Outcome::Allowed));
    assert!(matches!(s.review(&folder, &plain), Outcome::Allowed));
    s.run_scoped(folder, &plain).unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

/// A Shapefile Project folder access linked from its folder stays kept to it: a part swapped
/// afterwards for a link out of the folder is refused as the layer reads it again, though the
/// file it leads to is an ordinary one, and a hard link is too. Added by the user, it is read.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_assistant_project_folder_keeps_a_linked_shapefile_to_the_folder() {
    let (mut s, root) = saved_in_a_folder("kept");
    let (project, outside) = (root.join("project"), root.join("outside"));
    let folder = assistant(35693).0.with_access(AssistantAccess::ProjectFolder);
    let add = |name: &str| Call::command("layer.addData", json!({"path": project.join("cities.shp"), "name": name, "stream": true}));
    let names: &[&str] = if cfg!(unix) { &["Linked", "Hard"] } else { &["Hard"] };
    for name in names {
        assert!(matches!(s.review(&folder, &add(name)), Outcome::Allowed));
        s.run_scoped(folder.clone(), &add(name)).unwrap();
        assert!(s.map().layer_by_name(name).is_some_and(rustgis_map::Layer::is_streamed), "{name}");
    }
    s.run("layer.addData", &json!({"path": project.join("cities.shp"), "name": "Own", "stream": true})).unwrap();
    let dbf = project.join("cities.dbf");
    std::fs::rename(&dbf, outside.join("cities.dbf")).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.join("cities.dbf"), &dbf).unwrap();
        let error = s.run("layer.loadAll", &json!({"layer": "Linked"})).unwrap_err();
        assert!(error.contains(&format!("{} is no longer a plain file in the project folder", dbf.display())), "{error}");
        s.run("layer.loadAll", &json!({"layer": "Own"})).unwrap();
        std::fs::remove_file(&dbf).unwrap();
    }
    std::fs::hard_link(outside.join("cities.dbf"), &dbf).unwrap();
    let error = s.run("layer.loadAll", &json!({"layer": "Hard"})).unwrap_err();
    assert!(error.contains("no longer a plain file in the project folder"), "{error}");
    #[cfg(not(unix))]
    s.run("layer.loadAll", &json!({"layer": "Own"})).unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_assistant_project_folder_checks_bound_sources_and_protected_files() {
    if isolate_process_test("tests::permission_policy::permission_policy_assistant_project_folder_checks_bound_sources_and_protected_files")
    {
        return;
    }
    let (mut s, root) = saved_in_a_folder("bound");
    let project = root.join("project");
    let plugins = project.join("plugins");
    std::fs::create_dir(&plugins).unwrap();
    rustgis_plugins::store::set_dir(Some(plugins.clone()));
    let folder = assistant(35692).0.with_access(AssistantAccess::ProjectFolder);
    let fixture = grid_fgb("policy-project-folder-bound", 2);
    for (dir, name) in [(&project, "Inside"), (&root.join("outside"), "Outside"), (&plugins, "Protected")] {
        let path = dir.join("sites.fgb");
        std::fs::copy(&fixture, &path).unwrap();
        s.run("layer.addData", &json!({"path":path,"name":name,"stream":true})).unwrap();
        assert!(s.map().layer_by_name(name).unwrap().is_streamed());
    }
    let dest = project.join("out.geojson");
    let export = |layer| Call::command("share.exportLayer", json!({"layer":layer,"path":dest}));
    pending(&s, &folder, &export("Outside"));
    assert!(s.run_scoped(folder.clone(), &export("Outside")).is_err());
    assert!(!pending(&s, &folder, &export("Protected")).review().remember);
    assert!(s.run_scoped(folder.clone(), &export("Protected")).is_err());
    let protected_dest = Call::command("share.exportLayer", json!({"layer":"Cities","path":plugins.join("out.geojson")}));
    let ask = folder.clone().with_access(AssistantAccess::Ask);
    let prior = pending(&s, &ask, &protected_dest).remember().unwrap();
    assert!(s.run_remembered(folder.clone(), &prior, &protected_dest).is_err());
    assert!(!dest.exists());
    assert!(!plugins.join("out.geojson").exists());
    assert!(matches!(s.review(&folder, &export("Inside")), Outcome::Allowed));
    s.run_scoped(folder.clone(), &export("Inside")).unwrap();
    assert!(dest.is_file());

    let import = Call::command("project.importQgis", json!({"text":"<qgis/>"}));
    assert!(matches!(s.review(&folder, &import), Outcome::Refused(why) if why.contains("import it yourself")));
    let bad_script = Call::script(&format!(
        "share.exportLayer {}\nlayer.rename {}",
        json!({"layer":"Cities","path":project.join("partial.geojson")}),
        json!({"layer":"Missing","name":"New"})
    ));
    assert!(matches!(s.review(&folder, &bad_script), Outcome::Refused(_)));
    assert!(s.run_scoped(folder, &bad_script).is_err());
    assert!(!project.join("partial.geojson").exists());
    std::fs::remove_file(fixture).unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

/// A relative path is read from the saved project's folder and `~` is the home folder (#3390): the
/// access check sees the file the command will use, for every caller and level. At Ask the card
/// names the full path. With the project unsaved, an agent's relative path is refused at every level;
/// the user's is used as given, as before.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_relative_paths_are_checked_beside_the_project() {
    let (mut s, root) = saved_in_a_folder("given");
    let project = root.join("project");
    let (full, ask) = full_and_ask(33901);
    let standalone = |level| Scope::agent(AgentAccess::Level(level), false, "stdio", None, Arc::new(Live(AtomicBool::new(true))));
    let export = |name: &str| Call::command("share.exportLayer", json!({"layer": "Cities", "path": name}));
    // Ask: the card names the file beside the project, not the name as given.
    let card = pending(&s, &ask, &export("asked.geojson"));
    let beside = project.join("asked.geojson").display().to_string();
    assert!(card.review().details.iter().any(|d| d.places.contains(&beside)), "{:?}", card.review().details);
    // Full, for the assistant, the relay and the standalone server: written beside the project,
    // and the answer gives its full path.
    for (n, scope) in [full.clone(), outside_agent(AssistantAccess::Full), standalone(AssistantAccess::Full)].into_iter().enumerate() {
        let name = format!("full-{n}.geojson");
        assert!(matches!(s.review(&scope, &export(&name)), Outcome::Allowed));
        let answer = s.run_scoped(scope, &export(&name)).unwrap();
        assert!(project.join(&name).is_file(), "{answer}");
        assert!(!std::path::Path::new(&name).exists());
        assert!(answer.to_string().contains(&json!(project.join(&name).display().to_string()).to_string()), "{answer}");
    }
    // The user too (the issue's own case): beside the project, not in the working folder.
    let answer = s.run("share.exportLayer", &json!({"layer": "Cities", "path": "user.geojson"})).unwrap();
    assert!(project.join("user.geojson").is_file() && !std::path::Path::new("user.geojson").exists(), "{answer}");
    // A task from a file keeps to project edits, whoever runs it: its relative export is refused,
    // and nothing is written beside the project or in the working folder.
    let step = json!({"title": "Step", "command": "share.exportLayer", "params": {"layer": "Cities", "path": "imported.geojson"}});
    s.run("task.new", &json!({"name": "From a file", "imported": true, "steps": [step]})).unwrap();
    let run_it = Call::command("task.run", json!({"task": "From a file"}));
    assert!(s.run("task.run", &json!({"task": "From a file"})).is_err());
    for scope in [full.clone(), standalone(AssistantAccess::Full)] {
        assert!(s.run_scoped(scope, &run_it).is_err());
    }
    assert!(!project.join("imported.geojson").exists() && !std::path::Path::new("imported.geojson").exists());
    // An unsaved project has no folder: an agent's relative path is refused at every level, before
    // any file is looked at.
    let mut unsaved = world();
    let refusal = "rel-3390.geojson is relative and the project isn't saved yet: give a full path, or save the project first (relative paths are read from its folder).";
    let call = export("rel-3390.geojson");
    for scope in [
        full,
        ask,
        outside_agent(AssistantAccess::Full),
        outside_agent(AssistantAccess::ProjectFolder),
        standalone(AssistantAccess::Full),
        standalone(AssistantAccess::Ask),
    ] {
        assert!(matches!(unsaved.review(&scope, &call), Outcome::Refused(ref e) if e == refusal));
        assert_eq!(unsaved.run_scoped(scope, &call).unwrap_err().message(), refusal);
    }
    // An import's `dir`, the folder its data is read from, is held to the same rule.
    let import = Call::command("project.importQgis", json!({"path": temp_path("never-read-3390.qgs"), "dir": "data"}));
    let error = unsaved.run_scoped(standalone(AssistantAccess::Full), &import).unwrap_err();
    assert!(error.starts_with("data is relative and the project isn't saved yet"), "{error}");
    // Saving is how it gets a folder, so a relative save is told to give the full path.
    let save = Call::command("project.saveAs", json!({"path": "rel-3390.rgis"}));
    let error = unsaved.run_scoped(standalone(AssistantAccess::Full), &save).unwrap_err();
    assert_eq!(error.message(), "rel-3390.rgis is relative and the project isn't saved yet: give the full path to save it to.");
    assert!(unsaved.path.is_none() && !std::path::Path::new("rel-3390.rgis").exists());
    // A task an agent runs is held to the agent, so its step's relative path is refused too.
    let step = json!({"title": "Step", "command": "share.exportLayer", "params": {"layer": "Cities", "path": "rel-3390.geojson"}});
    unsaved.run("task.new", &json!({"name": "Relative", "steps": [step]})).unwrap();
    let error = unsaved.run_scoped(standalone(AssistantAccess::Full), &Call::command("task.run", json!({"task": "Relative"}))).unwrap_err();
    assert!(error.contains(refusal), "{error}");
    // Someone else's project text reads no files either way: refused as before, not for the path.
    let error = unsaved.run_scoped(Scope::peer(), &call).unwrap_err();
    assert!(!error.contains("isn't saved yet"), "{error}");
    assert!(!std::path::Path::new("rel-3390.geojson").exists());
    std::fs::remove_dir_all(root).unwrap();
}

/// A relative path from a project saved in RustGIS's own plugin folder, or a `~` path leading
/// there, is checked as the file it names: Full access still asks, and nothing is written (#3390).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_full_access_relative_and_home_paths_into_protected_folders_ask() {
    // `~` is the home folder: the isolated process's is the temporary folder, which holds the
    // tests' plugin folder.
    let temp = std::env::temp_dir();
    if isolate_process_test_with(
        "tests::permission_policy::permission_policy_full_access_relative_and_home_paths_into_protected_folders_ask",
        &[("HOME", &temp), ("USERPROFILE", &temp)],
    ) {
        return;
    }
    let mut s = world();
    let protected = rustgis_plugins::store::dir().unwrap();
    let made = !protected.exists();
    std::fs::create_dir_all(&protected).unwrap();
    let (full, _) = full_and_ask(33902);
    let standalone = Scope::agent(AgentAccess::Level(AssistantAccess::Full), false, "stdio", None, Arc::new(Live(AtomicBool::new(true))));
    // The project's file is never written: only its folder is read for the relative path.
    s.path = Some(protected.join("inside.rgis"));
    let relative = Call::command("share.exportLayer", json!({"layer": "Cities", "path": "out.geojson"}));
    let home = protected.parent().unwrap();
    assert_eq!(crate::cmd::given_paths::home_folder().as_deref(), Some(home));
    let name = protected.file_name().unwrap().to_string_lossy().into_owned();
    let tilde = Call::command("share.exportLayer", json!({"layer": "Cities", "path": format!("~/{name}/home.geojson")}));
    for scope in [full, outside_agent(AssistantAccess::Full), standalone] {
        for call in [&relative, &tilde] {
            assert!(!matches!(s.review(&scope, call), Outcome::Allowed));
            assert!(s.run_scoped(scope.clone(), call).is_err());
        }
    }
    assert!(!protected.join("out.geojson").exists() && !protected.join("home.geojson").exists());
    assert!(!std::path::Path::new("out.geojson").exists() && !std::path::Path::new("~").exists());
    // Outside it, `~` runs at Full access, into the home folder.
    s.path = None;
    let name = format!("home-3390-{}.geojson", std::process::id());
    let call = Call::command("share.exportLayer", json!({"layer": "Cities", "path": format!("~/{name}")}));
    let answer = s.run_scoped(outside_agent(AssistantAccess::Full), &call).unwrap();
    assert!(home.join(&name).is_file(), "{answer}");
    std::fs::remove_file(home.join(&name)).unwrap();
    if made {
        std::fs::remove_dir(&protected).unwrap();
    }
}

/// An approval of a call that names an element is of the element the name had then (#4352).
#[test]
fn an_approved_element_name_is_bound_to_its_element() {
    for command in [
        r#"layout.removeElement {"element":"A"}"#,
        r#"layout.update {"element":"A","x":50}"#,
        // A list of elements too: "A" is the element the approval saw, not whichever has the name later.
        r#"layout.align {"elements":["A"],"to":"left","relativeTo":"page"}"#,
    ] {
        let mut s = world();
        s.run("layout.new", &json!({"name":"Named","template":"blank"})).unwrap();
        let ids: Vec<Value> = ["A", "B"]
            .iter()
            .map(|name| {
                let id = s.run("layout.addElement", &json!({"kind":"text","text":"x"})).unwrap()["element"].clone();
                s.run("layout.update", &json!({"element":id,"name":name})).unwrap();
                id
            })
            .collect();
        let (scope, _) = assistant(4352);
        let tiles = json!({"url":"https://names-review.invalid/{z}/{x}/{y}.png"});
        let call = Call::script(&format!("{command}\nmap.addTiles {tiles}"));
        let approved = pending(&s, &scope, &call);
        // The name passes to the other element before the approved call runs.
        s.run("layout.update", &json!({"element":ids[0],"name":"C"})).unwrap();
        s.run("layout.update", &json!({"element":ids[1],"name":"A"})).unwrap();
        let before = serde_json::to_value(&s.project.layouts).unwrap();
        assert!(s.run_permitted(scope, approved.allow(), &call).is_err(), "{command}");
        assert_eq!(serde_json::to_value(&s.project.layouts).unwrap(), before, "{command}");
    }
}

#[test]
fn scoped_shape_preview_conditions_keep_the_owner_default_for_arrays() {
    use rustgis_data::error::ErrorCode;
    let mut s = super::with_raster();
    s.map_mut().editing.settings.enabled = true;
    s.map_mut()
        .add_layer(rustgis_map::Layer::new(0, rustgis_data::Dataset::new("preview points", rustgis_data::GeometryType::Point, vec![])));
    let params = json!({"layer": ["preview points"], "row": 0, "kind": "circle"});
    let direct = s.run("edit.previewShapeConversion", &params).unwrap_err();
    assert_eq!(ErrorCode::from_message(&direct), Some(ErrorCode::WrongLayerType), "{direct}");
    let full = Scope::agent(AgentAccess::Full, false, "preview-array-default", None, Arc::new(Live(AtomicBool::new(true))));
    let error = s
        .start_scoped_archive_read(full, &Call::command("edit.previewShapeConversion", params), None)
        .err()
        .expect("the owner-default raster must be refused before preparing the read");
    assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::WrongLayerType), "{error}");
}

/// Changing the active PostGIS connection invalidates an approval for `pg.exportLayer`, without
/// breaking unrelated approved PostGIS transitions such as `pg.disconnect` followed by `pg.status`.
#[test]
fn changing_the_postgis_connection_invalidates_an_approved_export() {
    let mut s = world();
    s.postgis = Some("postgresql://u:inline_secret@dev.invalid/gis?sslpassword=key_secret".into());
    let (full, _) = full_and_ask(4886);
    let call = Call::command("pg.exportLayer", json!({"layer": "Cities", "table": "cities_out", "replace": true}));
    let approved = pending(&s, &full, &call);
    assert!(!approved.review().remember);
    let shown = serde_json::to_string(&approved.review().details).unwrap();
    assert!(!shown.contains("inline_secret") && !shown.contains("key_secret"), "{shown}");
    s.postgis = Some("postgresql://u@prod.invalid/gis".into());
    let err = s.run_permitted(full.clone(), approved.allow(), &call).unwrap_err();
    assert!(err.contains("changed since you approved it"), "{err}");

    // A keyword connection whose application_name contains `://` still binds its host.
    s.postgis = Some("host=dev.invalid dbname=gis application_name='https://app.invalid'".into());
    let approved_kw = pending(&s, &full, &call);
    s.postgis = Some("host=prod.invalid dbname=gis application_name='https://app.invalid'".into());
    let err = s.run_permitted(full.clone(), approved_kw.allow(), &call).unwrap_err();
    assert!(err.contains("changed since you approved it"), "{err}");

    // An unidentifiable connection string is refused rather than bound to a constant fallback.
    s.postgis = Some("postgresql://user@host.invalid/db@ambiguous".into());
    assert!(matches!(s.review(&full, &call), Outcome::Refused(ref e) if e.contains("could not be identified")));

    // Disconnecting PostGIS does not invalidate unrelated stages in an approved script.
    s.postgis = Some("host=prod.invalid dbname=gis".into());
    let script = Call::script("pg.disconnect {}\npg.status {}");
    let approved_script = pending(&s, &full, &script);
    let res = s.run_permitted(full.clone(), approved_script.allow(), &script).unwrap();
    assert!(s.postgis.is_none(), "{res}");

    // A single approved script running `pg.connect` followed by `pg.exportLayer` binds the
    // planned connection (without leaking secrets) so the export stage verifies once connected.
    let connect_export = Call::script(
        "pg.connect {\"host\": \"dev.invalid\", \"database\": \"gis\", \"user\": \"u\", \"password\": \"s3cret\"}\n\
         pg.exportLayer {\"layer\": \"Cities\", \"table\": \"cities_out\"}",
    );
    let planned_export_places = s.planned_child_places(&full, &connect_export, 1).unwrap();
    let review = pending(&s, &full, &connect_export);
    let review_json = serde_json::to_string(&review.review().details).unwrap();
    assert!(review_json.contains("dev.invalid") && !review_json.contains("s3cret"), "{review_json}");
    let export_params = json!({"layer": "Cities", "table": "cities_out"});
    s.postgis = Some(
        crate::cmd::pg::planned_connection(&json!({"host": "dev.invalid", "database": "gis", "user": "u", "password": "s3cret"})).unwrap(),
    );
    let runtime_places = s.command_places("pg.exportLayer", &export_params).unwrap();
    assert_eq!(planned_export_places, runtime_places);
    // Switching to another database after connect still invalidates the export stage.
    s.postgis = Some("host=prod.invalid dbname=gis user=u".into());
    let wrong_places = s.command_places("pg.exportLayer", &export_params).unwrap();
    assert_ne!(planned_export_places, wrong_places);

    // `pg.connect` -> `pg.disconnect` -> `pg.exportLayer` clears the planned PostGIS binding.
    s.postgis = None;
    let connect_disconnect_export = Call::script(
        "pg.connect {\"host\": \"dev.invalid\", \"database\": \"gis\"}\n\
         pg.disconnect {}\n\
         pg.exportLayer {\"layer\": \"Cities\", \"table\": \"cities_out\"}",
    );
    let cleared_places = s.planned_child_places(&full, &connect_disconnect_export, 2).unwrap();
    assert!(cleared_places.contains(&json!({"postgis": null})), "{cleared_places:?}");
    assert!(!cleared_places.iter().any(|v| v.to_string().contains("dev.invalid")), "{cleared_places:?}");
}

/// A history's code written to a file (`path`) takes the file-write effect: at Ask an agent's call
/// asks (a standalone server, which can't ask, refuses it), at Project folder a new .py in the
/// project's folder runs and one elsewhere asks, and at Full access it runs anywhere. The file
/// holds what the command answers; it is never a data or project file.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_history_code_written_to_a_file_follows_the_access_level() {
    let (mut s, root) = saved_in_a_folder("history");
    let project = root.join("project");
    s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Cities", "distance": 100}})).unwrap();
    let script = |path: &std::path::Path| Call::command("gp.historyScript", json!({ "path": path }));
    let code = |path: &std::path::Path| Call::command("gp.historyCode", json!({"run": 0, "as": "cli", "path": path}));
    // Without a path it reads only, at every level.
    let ask = outside_agent(AssistantAccess::Ask);
    assert!(matches!(s.review(&ask, &Call::command("gp.historyScript", json!({}))), Outcome::Allowed));
    assert!(matches!(s.review(&ask, &Call::command("gp.historyScript", json!({"path": null}))), Outcome::Allowed));
    // At Ask it asks; a standalone server, with no one to ask, refuses.
    let inside = project.join("solution.py");
    pending(&s, &ask, &script(&inside));
    let standalone = Scope::agent(AgentAccess::Level(AssistantAccess::Ask), false, "stdio", None, Arc::new(Live(AtomicBool::new(true))));
    assert!(s.run_scoped(standalone, &script(&inside)).is_err());
    assert!(!inside.exists());
    // Project folder: a new file in the folder runs, one outside it or already there asks.
    let folder = outside_agent(AssistantAccess::ProjectFolder);
    let outside = root.join("outside/solution.py");
    let out = s.run_scoped(folder.clone(), &script(&inside)).unwrap();
    let written = std::fs::read_to_string(&inside).unwrap();
    assert_eq!(out["text"].as_str(), Some(written.as_str()));
    assert_eq!(out["path"].as_str(), Some(inside.to_str().unwrap()));
    assert!(written.contains("import rustgis") && written.contains("\"buffer\""), "{written}");
    s.run_scoped(folder.clone(), &code(&project.join("run.sh"))).unwrap();
    assert!(std::fs::read_to_string(project.join("run.sh")).unwrap().starts_with("rustgis-cli run --project "));
    for call in [script(&inside), script(&outside), code(&outside)] {
        pending(&s, &folder, &call);
    }
    // Full access writes anywhere.
    let full = outside_agent(AssistantAccess::Full);
    assert!(matches!(s.review(&full, &script(&outside)), Outcome::Allowed));
    s.run_scoped(full.clone(), &script(&outside)).unwrap();
    assert!(outside.is_file());
    // Only code files: never over a project, data or a file with no extension, at any level.
    for path in [project.join("atlas.rgis"), project.join("data.csv"), project.join("solution")] {
        let before = std::fs::read(&path).ok();
        for call in [script(&path), code(&path)] {
            let e = s.run_scoped(full.clone(), &call).unwrap_err();
            assert!(e.contains(".py, .sh or .txt"), "{e}");
        }
        assert_eq!(std::fs::read(&path).ok(), before, "{}", path.display());
    }
    // A .py that is a link to a project: the write would replace the project, so it is refused.
    #[cfg(unix)]
    {
        let link = project.join("export.py");
        std::os::unix::fs::symlink(project.join("atlas.rgis"), &link).unwrap();
        let before = std::fs::read(project.join("atlas.rgis")).unwrap();
        let e = s.run_scoped(full.clone(), &script(&link)).unwrap_err();
        assert!(e.contains("atlas.rgis") && e.contains(".py, .sh or .txt"), "{e}");
        assert_eq!(std::fs::read(project.join("atlas.rgis")).unwrap(), before);
    }
    for junk in [json!(""), json!(5), json!(["a.py"])] {
        assert!(s.run("gp.historyScript", &json!({ "path": junk })).is_err(), "{junk}");
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// `ParamKind::LineLayer` binds existing layers and carries legacy `%1` model output wires in the
/// policy planner (#2643).
#[test]
fn permission_policy_line_layer_binds_existing_layer_and_model_wires() {
    let mut s = world();
    let (scope, _) = assistant(901);
    // Running a LineLayer tool on an existing line layer succeeds in approval planning (does not
    // misclassify the existing layer as a missing MadeLayer).
    let direct = Call::command("gp.run", json!({"tool": "splitLineAtVertices", "params": {"input": "Rivers", "output": "SplitRivers"}}));
    assert!(matches!(s.review(&scope, &direct), Outcome::Allowed));
    // A legacy model wiring step 1's output (%1) into splitLineAtVertices's LineLayer input
    // passes planning rather than failing as a dynamic external target.
    s.run(
        "model.new",
        &json!({
            "name": "LinePipe",
            "steps": [
                {"tool": "splitLineAtVertices", "params": {"input": "Rivers", "output": "Step1"}},
                {"tool": "unsplitLine", "params": {"input": "%1", "output": "Step2"}}
            ]
        }),
    )
    .unwrap();
    let run_model = Call::command("model.run", json!({"name": "LinePipe"}));
    let approval = pending(&s, &scope, &run_model);
    assert!(
        approval.review().details.iter().any(|d| d.targets.iter().any(|t| t.contains("Rivers"))),
        "approval review must include bound LineLayer input Rivers: {:?}",
        approval.review().details
    );
    s.run_permitted(scope, approval.allow(), &run_model).unwrap();
    assert!(s.map().layer_by_name("Step2").is_some());
}

/// The QGIS style beside a file, read for an agent's call whose files were listed, reads only the
/// pictures embedded in it: one it names by its file is noted as not read. The user's own add
/// reads it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_full_access_reads_no_picture_file_a_style_beside_the_file_names() {
    let generated = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated");
    let folder = TempFolder::new("style-pictures");
    let dir = &folder.0;
    for sub in ["qml", "data"] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
    }
    // The style names its picture as ../data/icon.svg.
    std::fs::copy(generated.join("data/icon.svg"), dir.join("data/icon.svg")).unwrap();
    std::fs::copy(generated.join("qml/symbol-svg-marker-no-params.qml"), dir.join("qml/sites.qml")).unwrap();
    let sites = dir.join("qml/sites.geojson");
    let point =
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
    std::fs::write(&sites, point).unwrap();
    let unread = "isn't read for a call by the Assistant, an agent or a plugin";
    let mut s = world();
    let call = Call::command("layer.addData", json!({"path": sites}));
    let scope = outside_agent(AssistantAccess::Full);
    assert!(matches!(s.review(&scope, &call), Outcome::Allowed));
    let agents = s.run_scoped(scope, &call).unwrap().to_string();
    assert!(agents.contains("sites.qml") && agents.contains(unread), "{agents}");
    // The skip is a loss, under its code, in the answer and among the run's losses.
    let code = rustgis_data::loss::LossCode::DroppedStylePicture;
    assert!(agents.contains(code.spec().id), "{agents}");
    assert!(s.losses_given().iter().any(|(given, _)| *given == code), "{:?}", s.losses_given());
    let mut own = world();
    let users = own.run("layer.addData", &json!({"path": sites})).unwrap().to_string();
    assert!(users.contains("sites.qml") && !users.contains(unread) && !users.contains(code.spec().id), "{users}");
    assert!(!own.losses_given().iter().any(|(given, _)| *given == code), "{:?}", own.losses_given());
    // Approved at Ask, the add reads what was listed: the style is applied, its picture file isn't read.
    let ask = assistant(35693).0;
    let permit = pending(&s, &ask, &call).allow();
    let approved = s.run_permitted(ask, permit, &call).unwrap().to_string();
    assert!(approved.contains("sites.qml") && approved.contains(unread), "{approved}");
}

/// Import QGIS Style, approved for the Assistant, reads an embedded marker picture but not one
/// named by file; the user's own import reads the file.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_assistant_import_qgis_style_reads_only_embedded_pictures() {
    let generated = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated");
    let named = generated.join("qml/symbol-svg-marker-no-params.qml");
    let embedded = generated.join("qml/symbol-svg-marker-embedded.qml");
    let code = rustgis_data::loss::LossCode::DroppedStylePicture;
    let skipped = rustgis_map::qgis::IMAGE_NOT_LISTED;
    let ask = assistant(35695).0;
    let call = Call::command("style.importQgis", json!({"layer": "Cities", "path": named}));

    let mut agent = world();
    let permit = pending(&agent, &ask, &call).allow();
    let answer = agent.run_permitted(ask, permit, &call).unwrap().to_string();
    assert!(answer.contains(skipped) && answer.contains(code.spec().id), "{answer}");
    assert!(agent.losses_given().iter().any(|(given, _)| *given == code), "{:?}", agent.losses_given());

    // A raster does not take the vector style's symbols. Its skipped note says so, and the
    // caller-specific picture refusal parsed for those unused symbols is withdrawn.
    let mut raster_agent = world();
    raster_agent
        .run(
            "layer.addDataText",
            &json!({
                "fileName": "grid.asc",
                "text": "ncols 2\nnrows 2\nxllcorner 0\nyllcorner 0\ncellsize 1\nNODATA_value -9999\n1 2\n3 4\n",
                "qgisStyle": false
            }),
        )
        .unwrap();
    let raster_call = Call::command("style.importQgis", json!({"layer": "grid", "path": named}));
    let raster_scope = assistant(35697).0;
    let permit = pending(&raster_agent, &raster_scope, &raster_call).allow();
    let answer = raster_agent.run_permitted(raster_scope, permit, &raster_call).unwrap().to_string();
    assert!(answer.contains("feature layer's symbols") && !answer.contains(skipped) && !answer.contains(code.spec().id), "{answer}");
    assert!(!raster_agent.losses_given().iter().any(|(given, _)| *given == code), "{:?}", raster_agent.losses_given());

    let embedded_call = Call::command("style.importQgis", json!({"layer": "Cities", "path": embedded}));
    let embedded_scope = assistant(35696).0;
    let mut embedded_agent = world();
    let permit = pending(&embedded_agent, &embedded_scope, &embedded_call).allow();
    let answer = embedded_agent.run_permitted(embedded_scope, permit, &embedded_call).unwrap().to_string();
    assert!(!answer.contains(code.spec().id), "{answer}");
    assert!(matches!(embedded_agent.map().layer_by_name("Cities").unwrap().symbol(0).marker, rustgis_map::Marker::Picture(_)));

    let mut own = world();
    let answer = own.run("style.importQgis", &json!({"layer": "Cities", "path": named})).unwrap().to_string();
    assert!(!answer.contains(skipped) && !answer.contains(code.spec().id), "{answer}");
    assert!(matches!(own.map().layer_by_name("Cities").unwrap().symbol(0).marker, rustgis_map::Marker::Picture(_)));
    assert!(!own.losses_given().iter().any(|(given, _)| *given == code), "{:?}", own.losses_given());
}

/// A style supplied with a file's contents has no folder for every caller. An agent gets the same
/// coded picture loss from Add Data Text and Add Data Bytes as the user, while an embedded picture
/// is read without that loss.
#[test]
fn permission_policy_agent_add_data_text_and_bytes_report_unread_qgis_style_pictures() {
    use base64::Engine;
    let points =
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
    let style = |picture: &str| {
        format!(
            r#"<qgis version="3.40.0"><renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0"><layer class="SvgMarker"><Option type="Map"><Option name="name" value="{picture}"/></Option></layer></symbol></symbols></renderer-v2></qgis>"#
        )
    };
    let code = rustgis_data::loss::LossCode::DroppedMarkerPicture;
    let agent = || Scope::agent(AgentAccess::Full, false, "qgis-style-text", None, Arc::new(Live(AtomicBool::new(true))));

    for call in [
        Call::command("layer.addDataText", json!({"fileName": "sites.geojson", "text": points, "qgisStyleText": style("picture.svg")})),
        Call::command(
            "layer.addDataBytes",
            json!({
                "fileName": "sites.geojson",
                "data": base64::engine::general_purpose::STANDARD.encode(points),
                "qgisStyleText": style("picture.svg")
            }),
        ),
    ] {
        let mut session = world();
        let scope = agent();
        assert!(matches!(session.review(&scope, &call), Outcome::Allowed));
        let answer = session.run_scoped(scope, &call).unwrap();
        assert_eq!(answer["qgisStyle"]["notes"][0]["loss"], code.spec().id, "{answer}");
        assert!(session.losses_given().iter().any(|(given, _)| *given == code), "{:?}", session.losses_given());
    }

    let svg = base64::engine::general_purpose::STANDARD
        .encode(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 4"><rect width="8" height="4" fill="#c81e1e"/></svg>"##);
    let call = Call::command(
        "layer.addDataText",
        json!({"fileName": "sites.geojson", "text": points, "qgisStyleText": style(&format!("base64:{svg}"))}),
    );
    let mut session = world();
    let answer = session.run_scoped(agent(), &call).unwrap();
    let layer_id = answer["layer"].as_u64().unwrap() as u32;
    assert!(matches!(session.map().layer(layer_id).unwrap().symbol(0).marker, rustgis_map::Marker::Picture(_)));
    assert!(
        answer["qgisStyle"]["notes"].as_array().is_some_and(|notes| notes.iter().all(|note| note["loss"] != code.spec().id)),
        "{answer}"
    );
    assert!(!session.losses_given().iter().any(|(given, _)| *given == code), "{:?}", session.losses_given());
}

/// Import QGIS Project from a connected agent with an explicit full grant leaves marker pictures
/// named by file unread and reports the coded loss in its answer and session; the user's own
/// import reads them. Assistant-level imports are refused before approval because their generated
/// file and network operations cannot be listed (`permission_policy_assistant_full_access_refuses_generated_imports`).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_agent_import_qgis_project_reads_only_embedded_style_pictures() {
    let generated = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated");
    let project = generated.join("qgs/svg-markers.qgs");
    let call = Call::command("project.importQgis", json!({"path": project}));
    let agent = Scope::agent(AgentAccess::Full, false, "qgis-project", None, Arc::new(Live(AtomicBool::new(true))));
    let code = rustgis_data::loss::LossCode::DroppedStylePicture;
    let skipped = rustgis_map::qgis::IMAGE_NOT_LISTED;

    let mut called = world();
    assert!(matches!(called.review(&agent, &call), Outcome::Allowed));
    let answer = called.run_scoped(agent, &call).unwrap().to_string();
    assert!(answer.contains(skipped) && answer.contains(code.spec().id), "{answer}");
    assert!(called.losses_given().iter().any(|(given, _)| *given == code), "{:?}", called.losses_given());

    let mut own = world();
    let answer = own.run("project.importQgis", &json!({"path": project})).unwrap().to_string();
    assert!(!answer.contains(skipped) && !answer.contains(code.spec().id), "{answer}");
    assert!(!own.losses_given().iter().any(|(given, _)| *given == code), "{:?}", own.losses_given());
}

/// An add the user approved that runs with no open guard (its file is in RustGIS's own plugin
/// folder, which only an approval runs) still reads only the pictures embedded in the style
/// beside it: the rule follows the caller, not the guard.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn permission_policy_an_approved_unguarded_add_reads_no_picture_file_a_style_names() {
    if isolate_process_test("tests::permission_policy::permission_policy_an_approved_unguarded_add_reads_no_picture_file_a_style_names") {
        return;
    }
    // The session first, which sets the tests' own plugin folder; then one of this test's, removed
    // however it ends, so nothing is written to a real one.
    let mut s = world();
    let store = TempFolder::new("unguarded-plugins");
    rustgis_plugins::store::set_dir(Some(store.0.clone()));
    let protected = rustgis_plugins::store::dir().unwrap();
    let generated = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated");
    let pictures = TempFolder::new("unguarded-pictures");
    let icon = pictures.0.join("icon.svg");
    std::fs::copy(generated.join("data/icon.svg"), &icon).unwrap();
    // The style names its picture by its full path, outside the plugin folder.
    let qml = std::fs::read_to_string(generated.join("qml/symbol-svg-marker-no-params.qml")).unwrap();
    std::fs::write(protected.join("sites.qml"), qml.replace("../data/icon.svg", &icon.display().to_string())).unwrap();
    let sites = protected.join("sites.geojson");
    let point =
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
    std::fs::write(&sites, point).unwrap();
    let scope = assistant(35694).0.with_access(AssistantAccess::Full);
    let call = Call::command("layer.addData", json!({"path": sites}));
    let permit = pending(&s, &scope, &call).allow();
    let approved = s.run_permitted(scope, permit, &call).unwrap().to_string();
    assert!(approved.contains("sites.qml") && approved.contains("isn't read for a call by the Assistant"), "{approved}");
    // The user's own add of the same file reads it.
    let users = s.run("layer.addData", &json!({"path": sites})).unwrap().to_string();
    assert!(users.contains("sites.qml") && !users.contains("isn't read for a call"), "{users}");
}

/// After a map rename, an exact plan refuses Identify WMS Layer only when it reads its tile
/// layer's mask (#2530): a layer without one, or an answer given as text, is planned as before.
#[test]
fn identifying_a_wms_layer_after_a_map_rename_is_refused_only_when_it_reads_a_mask() {
    let mut s = world();
    let url = "https://maps.example.com/wms?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=roads&STYLES=&CRS=EPSG:3857&BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256&FORMAT=image/png";
    s.map_mut().tiles.push(rustgis_map::tiles::TileLayer::new("Roads", rustgis_map::tiles::TileKind::Raster, url));
    let (scope, _) = assistant(132);
    let after_rename = |params: Value| Call::script(&format!("map.rename {}\nidentify.featureInfo {params}", json!({"name": "Renamed"})));
    let at = json!({"layer": "Roads", "lon": 8.5, "lat": 47.4, "request": true});
    let text = json!({"layer": "Roads", "text": "{}"});
    assert!(!matches!(s.review(&scope, &after_rename(at.clone())), Outcome::Refused(_)), "no mask");
    s.map_mut().tiles[0].mask = Some("Countries".into());
    assert!(!matches!(s.review(&scope, &after_rename(text)), Outcome::Refused(_)), "an answer given");
    let Outcome::Refused(why) = s.review(&scope, &after_rename(at.clone())) else { panic!("masked: not refused") };
    let refusal = "a later map selector follows a rename whose namespace cannot be frozen; split the request or run it yourself";
    assert_eq!(why, format!("line 2 (identify.featureInfo): {refusal}"));
    // A mask naming no polygon layer reads none.
    s.map_mut().tiles[0].mask = Some("Gone".into());
    assert!(!matches!(s.review(&scope, &after_rename(at)), Outcome::Refused(_)), "no mask layer");
}

/// Unmasked Identify WMS Layer still freezes its `dataset` selector and default target in the plan,
/// matching `service.add`, and adds the mask layer when masked (#2530).
#[test]
fn identifying_a_wms_layer_keeps_dataset_selector_and_default_target_in_plan() {
    let mut s = world();
    let url = "https://maps.example.com/wms?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=roads&STYLES=&CRS=EPSG:3857&BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256&FORMAT=image/png";
    s.map_mut().tiles.push(rustgis_map::tiles::TileLayer::new("Roads", rustgis_map::tiles::TileKind::Raster, url));
    s.map_mut().tiles.push(rustgis_map::tiles::TileLayer::new("Other", rustgis_map::tiles::TileKind::Raster, url));
    let (scope, _) = assistant(133);
    let roads = Call::command("identify.featureInfo", json!({"layer": "Roads", "lon": 8.5, "lat": 47.4, "request": true}));
    let other = Call::command("identify.featureInfo", json!({"layer": "Other", "lon": 8.5, "lat": 47.4, "request": true}));
    // An approval for Roads must not authorize Other (the dataset selector stays frozen).
    let approval = pending(&s, &scope, &roads);
    assert!(s.run_permitted(scope.clone(), approval.allow(), &other).unwrap_err().contains("changed"));
    // Unmasked keeps the default target (the active layer), matching pre-PR and service.add.
    let approval = pending(&s, &scope, &roads);
    s.active_layer = s.map().layer_by_name("Cities").map(|l| l.id);
    assert!(s.run_permitted(scope.clone(), approval.allow(), &roads).unwrap_err().contains("changed"));
    // Unchanged state runs as approved.
    let approval = pending(&s, &scope, &roads);
    s.run_permitted(scope.clone(), approval.allow(), &roads).unwrap();
    // Masked also binds the mask polygon layer in the plan.
    s.map_mut().tiles[0].mask = Some("Countries".into());
    let masked_script =
        Call::script(&format!("identify.featureInfo {}", json!({"layer": "Roads", "lon": 8.5, "lat": 47.4, "request": true})));
    let approval = pending(&s, &scope, &masked_script);
    assert!(
        approval.review().details.iter().any(|d| d.targets.iter().any(|t| t.contains("Countries"))),
        "masked identify.featureInfo must bind mask layer Countries: {:?}",
        approval.review().details
    );
}

/// After a map rename, an exact plan refuses a later call that binds a layer by its name. Add Tile
/// Layer and Add Service Layer bind one only through a mask (#2530): without one they are planned
/// as before; with one they are refused, saying why.
#[test]
fn adding_tiles_after_a_map_rename_is_refused_only_with_a_mask() {
    const WMS: &str = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink"><Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://maps.example.com/wms?"/></Get></HTTP></DCPType></GetMap></Request><Layer><Title>Root</Title><CRS>EPSG:3857</CRS><Layer><Name>roads</Name><Title>Roads</Title></Layer></Layer></Capability></WMS_Capabilities>"#;
    let s = world();
    let (scope, _) = assistant(131);
    let tiles =
        |mask: Value| ("map.addTiles", json!({"url": "https://tiles.example.com/{z}/{x}/{y}.png", "name": "Drought", "mask": mask}));
    let wms = |mask: Value| ("service.add", json!({"url": "https://maps.example.com/wms", "layer": "roads", "text": WMS, "mask": mask}));
    let after_rename = |(id, params): (&str, Value)| Call::script(&format!("map.rename {}\n{id} {params}", json!({"name": "Renamed"})));
    for none in [Value::Null, json!(" ")] {
        for call in [tiles(none.clone()), wms(none.clone())] {
            let id = call.0;
            assert!(!matches!(s.review(&scope, &after_rename(call)), Outcome::Refused(_)), "{id} {none}");
        }
    }
    for call in [tiles(json!("Countries")), wms(json!("Countries")), tiles(json!(true)), wms(json!(true))] {
        let id = call.0;
        let Outcome::Refused(why) = s.review(&scope, &after_rename(call)) else { panic!("{id}: not refused") };
        let refusal = "a later map selector follows a rename whose namespace cannot be frozen; split the request or run it yourself";
        assert_eq!(why, format!("line 2 ({id}): {refusal}"));
    }
}

/// #4735: a control point fit asked by the Assistant or MCP is admitted as a read made on a thread (a view with no effects, so nothing
/// is asked): it lands the answer the command gives in the session, with no Undo step, and a Cancel stops it before anything lands.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_scoped_control_point_fit_lands_the_session_answer() {
    use rustgis_analysis::control::Control;
    let mut s = super::world();
    let p = json!({"compare": true, "points": [[0, 0, 10.0, 45.0], [10, 0, 10.01, 45.0], [0, 10, 10.0, 44.99], [10, 10, 10.01, 44.99]]});
    let here = s.run("raster.gcpFit", &p).unwrap();
    let call = Call::command("raster.gcpFit", p);
    let (scope, _) = assistant(4735);
    assert!(matches!(s.review(&scope, &call), Outcome::Allowed), "a fit asks for nothing");
    let depth = s.undo_depth();
    let read = s.start_scoped_archive_read(scope.clone(), &call, None).unwrap().run(&Control::new()).unwrap();
    let there = crate::cmd::reads::read_land(&mut s, read).unwrap();
    assert_eq!(there, here, "made ahead or here, the same answer");
    assert_eq!(s.undo_depth(), depth, "a fit is a measurement: no Undo step");
    let cancelled = Control::new();
    cancelled.cancel();
    assert!(s.start_scoped_archive_read(scope, &call, None).unwrap().run(&cancelled).is_err());
}

/// #6402: an agent adding a STAC item's asset has the item read on a thread, and is answered with the layer
/// added, as when the command runs in the session, not that its file is still coming.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_scoped_stac_asset_is_answered_with_its_layer() {
    use rustgis_analysis::control::Control;
    let item = r#"{"type": "Feature", "id": "S2_1", "geometry": null, "properties": {}, "links": [],
        "assets": {"places": {"href": "{base}/places.geojson", "roles": ["data"]}}}"#;
    let places = r#"{"type": "Feature", "properties": {"n": 1}, "geometry": {"type": "Point", "coordinates": [7.5, 46.5]}}"#;
    let base = super::serve_routes(vec![("/item.json", item.into()), ("/places.geojson", places.into())], 2);
    let mut s = Session::new(crate::Project::default());
    let call = Call::command("stac.addAsset", json!({"url": format!("{base}/item.json")}));
    let (scope, _) = assistant(6402);
    let permit = match s.review(&scope, &call) {
        Outcome::NeedsApproval(pending) => Some(pending.allow()),
        Outcome::Allowed => None,
        Outcome::Refused(why) => panic!("{why}"),
    };
    let read = s.start_scoped_archive_read(scope, &call, permit).unwrap().run(&Control::new()).unwrap();
    assert!(s.map().layers.is_empty(), "nothing is added before it lands");
    let landed = crate::cmd::reads::read_land(&mut s, read).unwrap();
    assert_eq!((landed["features"].clone(), landed.get("pending")), (json!(1), None), "{landed}");
    assert_eq!((s.map().layers.len(), s.undo_depth()), (1, 1), "one Undo step");
    assert!(s.take_url_requests().is_empty());
    s.run("edit.undo", &json!({})).unwrap();
    assert!(s.map().layers.is_empty());
    s.run("edit.redo", &json!({})).unwrap();
    assert_eq!(s.map().layers.len(), 1);
}

/// The warp the tests below ask for: a scan on a grid in UTM, fitted by an affine through six points.
#[cfg(not(target_arch = "wasm32"))]
fn scoped_warp(name: &str) -> Value {
    let map = |c: f64, r: f64| (500_000.0 + 10.0 * c + 2.0 * r, 4_000_000.0 - 10.0 * r + c);
    json!({"layer": "scan", "transform": "affine", "pointsCrs": 32613, "crs": 32613, "points": super::points_of(map), "name": name})
}

/// #4735: a warp asked by the Assistant or MCP is made ahead on a thread and lands what the command makes in the session: the same
/// pixels, the layer added as one Undo step; a Cancel stops it before a layer is added.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_scoped_warp_is_made_ahead_and_lands_the_layer_the_session_makes() {
    use rustgis_analysis::control::Control;
    let mut s = super::world();
    super::scan_layer(&mut s, "scan");
    let here = s.run("raster.georeference", &scoped_warp("here")).unwrap();
    let call = Call::command("raster.georeference", scoped_warp("ahead"));
    let (scope, _) = assistant(4736);
    assert!(matches!(s.review(&scope, &call), Outcome::Allowed), "a warp into a new layer asks for nothing");
    let depth = s.undo_depth();
    let made = crate::cmd::imagery::made::count();
    let read = s.start_scoped_archive_read(scope.clone(), &call, None).unwrap().run(&Control::new()).unwrap();
    assert_eq!(crate::cmd::imagery::made::count() - made, 1, "the warp is made ahead, once");
    assert!(s.map().layer_by_name("ahead").is_none(), "nothing is added before it lands");
    let landed = crate::cmd::imagery::made::count();
    let there = crate::cmd::reads::read_land(&mut s, read).unwrap();
    assert_eq!(crate::cmd::imagery::made::count(), landed, "the landing took the warp made ahead");
    assert_eq!(s.undo_depth(), depth + 1, "one Undo step");
    let bits = |s: &Session, v: &Value| -> Vec<u32> {
        super::out_raster(s, v).bands.iter().flat_map(|b| b.data.iter().map(|x| x.to_bits())).collect()
    };
    assert_eq!(bits(&s, &here), bits(&s, &there));
    let cancelled = Control::new();
    cancelled.cancel();
    let call = Call::command("raster.georeference", scoped_warp("cancelled"));
    assert!(s.start_scoped_archive_read(scope, &call, None).unwrap().run(&cancelled).is_err());
    assert!(s.map().layer_by_name("cancelled").is_none());
}

/// #4735: a warp that writes a file waits for the user's approval before it starts, as it does when it runs in the session; once
/// approved the file is staged on the thread and goes in place as the layer lands; the pixels changing meanwhile refuse the landing
/// and leave the file and the folder as they were.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_scoped_warp_that_writes_a_file_is_approved_first_and_staged_ahead() {
    use rustgis_analysis::control::Control;
    let folder = TempFolder::new("scoped-warp");
    let file = folder.0.join("warped.tif");
    let mut s = super::world();
    super::scan_layer(&mut s, "scan");
    let mut params = scoped_warp("written");
    params["path"] = json!(file.display().to_string());
    let call = Call::command("raster.georeference", params.clone());
    let (scope, _) = assistant(4737);
    let listing = || {
        let mut names: Vec<String> =
            std::fs::read_dir(&folder.0).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    };
    // Asked without approval it doesn't start.
    let refused = s.start_scoped_archive_read(scope.clone(), &call, None).err().expect("a file write needs approval");
    assert!(refused.contains("approval-required"), "{refused}");
    // So does what reads the scan's own file: a fit that keeps the source.
    let mut keep = params.clone();
    keep["keepSource"] = json!(true);
    keep["path"] = Value::Null;
    keep.as_object_mut().unwrap().remove("name");
    let keep = Call::command("raster.georeference", keep);
    assert!(matches!(s.review(&scope, &keep), Outcome::NeedsApproval(_)), "keepSource reads the file");
    let refused = s.start_scoped_archive_read(scope.clone(), &keep, None).err().expect("keepSource needs approval");
    assert!(refused.contains("approval-required"), "{refused}");
    // Approved, the pixels change before it lands: refused, nothing written, nothing left.
    let read =
        s.start_scoped_archive_read(scope.clone(), &call, Some(pending(&s, &scope, &call).allow())).unwrap().run(&Control::new()).unwrap();
    assert!(!file.exists() && listing().iter().any(|n| n.ends_with(".tmp")), "staged beside its place: {:?}", listing());
    let before = crate::cmd::imagery::raster(&s, &json!({"layer": "scan"}), "test fixture").unwrap();
    let mut raised = (*before).clone();
    raised.bands.iter_mut().for_each(|b| b.data.iter_mut().for_each(|v| *v += 1000.0));
    let id = s.map().layer_by_name("scan").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().data = Some(rustgis_data::raster::LayerPixels::new(Arc::new(raised)));
    let said = crate::cmd::reads::read_land(&mut s, read).unwrap_err();
    assert!(said.contains("the layer changed while the warp ran"), "{said}");
    assert!(listing().is_empty() && s.map().layer_by_name("written").is_none(), "{:?}", listing());
    // Approved and unchanged: the file and the layer land together.
    let read =
        s.start_scoped_archive_read(scope.clone(), &call, Some(pending(&s, &scope, &call).allow())).unwrap().run(&Control::new()).unwrap();
    let there = crate::cmd::reads::read_land(&mut s, read).unwrap();
    assert_eq!(there["path"], json!(file.display().to_string()));
    assert_eq!(listing(), ["warped.tif"]);
    assert!(s.map().layer_by_name("written").is_some());
}

/// #6172: a fitted scan's layer made and its file written in one job, asked by the Assistant or MCP, waits for approval before
/// anything is prepared, and once approved lands the layer and the file together.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_scoped_warp_of_a_fitted_scan_that_writes_its_file_is_approved_first_and_lands_with_it() {
    use rustgis_analysis::control::Control;
    let folder = TempFolder::new("scoped-fitted-save");
    let file = folder.0.join("saved.tif");
    let mut s = Session::new(Project::default());
    super::move_scan::add_scan(&mut s, 1);
    let points = json!([[0, 0, 10, 22], [40, 0, 14, 22], [0, 20, 10, 20], [40, 20, 14, 20]]);
    s.run("raster.georeference", &json!({"layer": "portrait", "transform": "affine", "points": points, "keepSource": true})).unwrap();
    let params = json!({"layer": "portrait", "transform": "affine", "points": points, "name": "saved", "path": file.display().to_string()});
    let call = Call::command("raster.georeference", params);
    let (scope, _) = assistant(6172);
    assert!(matches!(s.review(&scope, &call), Outcome::NeedsApproval(_)), "the file it writes asks");
    let refused = s.start_scoped_archive_read(scope.clone(), &call, None).err().expect("a file write needs approval");
    assert!(refused.contains("approval-required"), "{refused}");
    assert!(!file.exists() && std::fs::read_dir(&folder.0).unwrap().next().is_none(), "nothing was prepared");
    let read =
        s.start_scoped_archive_read(scope.clone(), &call, Some(pending(&s, &scope, &call).allow())).unwrap().run(&Control::new()).unwrap();
    let there = crate::cmd::reads::read_land(&mut s, read).unwrap();
    assert_eq!(there["path"], json!(file.display().to_string()));
    assert!(rustgis_data::raster::read_path(&file).is_ok(), "the file is there");
    assert!(s.map().layer_by_name("saved").is_some());
    assert!(s.map().layer_by_name("portrait").unwrap().raster.as_ref().unwrap().georef.is_some(), "the scan keeps its fit");
}

/// #2008: an export the Assistant or an MCP client asks for writes its file on its read's thread,
/// asked first as before, and lands as the window's own exports do: the file it wrote isn't taken
/// for one it would replace. Saves stay where they run, one at a time with the window's.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn agents_exports_are_written_off_the_window() {
    use crate::BackgroundCaller::{Assistant, Mcp};
    use rustgis_analysis::control::Control;
    let mut s = super::world();
    for command in crate::cmd::all().into_iter().filter(|c| crate::cmd::exports::runs_in_background(c.id).is_some()) {
        let saves = matches!(command.id, "project.save" | "project.saveAs");
        for caller in [Assistant, Mcp] {
            assert_eq!(s.starts_in_background_on(command.id, &json!({"path": "out"}), caller, true), !saves, "{} {caller:?}", command.id);
            assert!(!s.starts_in_background_on(command.id, &json!({}), caller, false), "{} in the browser", command.id);
        }
    }
    // Without a path these answer with their text, which has no file to wait for.
    assert!(!s.starts_in_background("data.convert", &json!({"to": "geojson"}), Mcp));
    assert!(!s.starts_in_background("imagery.mesh", &json!({}), Assistant));
    let folder = TempFolder::new("scoped-export");
    let file = folder.0.join("countries.geojson");
    let call = Call::command("share.exportLayer", json!({"layer": "Countries", "path": file.display().to_string()}));
    let (scope, _) = assistant(2008);
    let refused = s.start_scoped_archive_read(scope.clone(), &call, None).err().expect("a file write needs approval");
    assert!(refused.contains("approval-required"), "{refused}");
    let start = |s: &mut Session| s.start_scoped_archive_read(scope.clone(), &call, Some(pending(s, &scope, &call).allow())).unwrap();
    let ahead = start(&mut s);
    assert!(ahead.reads() && !file.exists(), "nothing is written before its thread runs");
    let read = ahead.run(&Control::new()).unwrap();
    assert!(read.exported() && file.exists());
    let mark = s.notice_mark();
    let answer = crate::cmd::reads::read_land(&mut s, read).unwrap();
    assert_eq!(answer["path"], json!(file.display().to_string()));
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("countries.geojson")), "{:?}", s.notices_since(mark));

    // The command's conditions are asked before it is prepared, as they are before it runs.
    let raster = json!({"layer": "Countries", "path": folder.0.join("no.tif").display().to_string()});
    let unready = Call::command("share.exportRaster", raster);
    let permit = pending(&s, &scope, &unready).allow();
    let refused = s.start_scoped_archive_read(scope.clone(), &unready, Some(permit)).err().expect("refused before it is prepared");
    let permit = pending(&s, &scope, &unready).allow();
    assert_eq!(refused, s.run_permitted(scope.clone(), permit, &unready).unwrap_err().to_string());

    // Cancelled: nothing written, and the one there is kept.
    let kept = std::fs::read(&file).unwrap();
    let stopped = Control::stoppable();
    stopped.cancel();
    let read = start(&mut s).run(&stopped).unwrap();
    assert!(!read.exported());
    assert!(crate::cmd::reads::read_land(&mut s, read).is_err());
    assert_eq!(std::fs::read(&file).unwrap(), kept);

    // Written, then the project was replaced: refused, and the refusal says the file is there.
    let read = start(&mut s).run(&Control::new()).unwrap();
    s.run("project.new", &json!({})).unwrap();
    let said = crate::cmd::reads::read_land(&mut s, read).unwrap_err();
    assert!(said.contains("countries.geojson"), "{said}");
}

/// `map.extractTiles` as the Assistant's or an MCP client's export: it reads the approved layer's
/// archive and writes the approved file, nothing before the approval, nothing once revoked, and
/// never over an archive the map reads. A plugin without the files and network permissions can't
/// run it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_scoped_pmtiles_extract_reads_and_writes_only_what_was_approved() {
    use crate::BackgroundCaller::{Assistant, Mcp};
    use rustgis_analysis::control::Control;
    if isolate_process_test("tests::permission_policy::a_scoped_pmtiles_extract_reads_and_writes_only_what_was_approved") {
        return;
    }
    /// Revoked as soon as the server has answered something.
    struct UntilServed(Arc<std::sync::atomic::AtomicUsize>);
    impl Revocation for UntilServed {
        fn allows(&self, _: Effects) -> bool {
            self.0.load(Ordering::SeqCst) == 0
        }
    }
    let folder = TempFolder::new("scoped-extract");
    let (url, sent) = super::serve_ranges(super::extract_fixture());
    let served = || sent.load(Ordering::SeqCst);
    let mut s = super::extract_session(Session::new(Project::default()), &url);
    let params = |path: &std::path::Path| json!({"name":"Atlas","bounds":[0,0,12,45],"minZoom":1,"maxZoom":1,"path":path});
    let call = |path: &std::path::Path| Call::command("map.extractTiles", params(path));
    let file = folder.0.join("east.pmtiles");
    let extract = call(&file);
    let mcp = Scope::agent(AgentAccess::Level(AssistantAccess::Ask), true, "relay", None, Arc::new(Live(AtomicBool::new(true))));
    for caller in [Assistant, Mcp] {
        assert!(s.starts_in_background("map.extractTiles", &json!({"path":file}), caller));
    }
    for scope in [assistant(557).0, mcp] {
        let refused = s.start_scoped_archive_read(scope.clone(), &extract, None).err().expect("it asks first");
        assert!(refused.contains("approval-required"), "{refused}");

        // Another layer took the approved one's name and place: the approval was of its address.
        let permit = pending(&s, &scope, &extract).allow();
        let address = std::mem::replace(&mut s.map_mut().tiles[0].url, "https://tiles.invalid/other.pmtiles".into());
        assert!(s.start_scoped_archive_read(scope.clone(), &extract, Some(permit)).is_err(), "the layer changed");
        s.map_mut().tiles[0].url = address;

        // The archive of a layer in the map, approved or not.
        let open = folder.0.join("open.pmtiles");
        std::fs::write(&open, super::extract_fixture()).unwrap();
        s.run("map.addTiles", &json!({"id":"local","name":"Local","url":open})).unwrap();
        let over = call(&open);
        let permit = pending(&s, &scope, &over).allow();
        let refused = s.start_scoped_archive_read(scope.clone(), &over, Some(permit)).err().expect("the map reads it");
        assert!(refused.contains("the archive of tile layer 'Local'"), "{refused}");
        assert_eq!(std::fs::read(&open).unwrap(), super::extract_fixture());
        s.run("map.removeTiles", &json!({"name":"Local"})).unwrap();

        let permit = pending(&s, &scope, &extract).allow();
        let ahead = s.start_scoped_archive_read(scope.clone(), &extract, Some(permit)).unwrap();
        assert!(!file.exists() && served() == 0, "nothing is read or written before its thread runs");
        let read = ahead.run(&Control::new()).unwrap();
        assert!(read.exported() && file.exists());
        let answer = crate::cmd::reads::read_land(&mut s, read).unwrap();
        assert_eq!((&answer["path"], &answer["tiles"]), (&json!(file), &json!(1)));
        std::fs::remove_file(&file).unwrap();
        crate::render::rustgis_tiles::cache::reload_archive(&s.map().tiles[0].url);
        sent.store(0, Ordering::SeqCst);
    }

    // Revoked after the header: no tile is asked for and nothing is written.
    let scope = Scope::assistant(558, Arc::new(UntilServed(sent.clone())));
    let permit = pending(&s, &scope, &extract).allow();
    let ahead = s.start_scoped_archive_read(scope, &extract, Some(permit)).unwrap();
    let read = ahead.run(&Control::new());
    assert!(!read.is_ok_and(|read| read.exported()) && !file.exists());
    assert!((1..=16 << 10).contains(&served()), "only the header: {} bytes", served());

    sent.store(0, Ordering::SeqCst);
    let pkg = rustgis_plugins::Package::from_zip(&rustgis_plugins::testing::package("eng-extract", &["edit"])).unwrap();
    let plugin = rustgis_plugins::load(pkg, "test").unwrap();
    let refused = s.as_session_plugin(plugin, |s| s.run("map.extractTiles", &params(&file))).unwrap().unwrap_err();
    assert!(refused.contains("map.extractTiles"), "{refused}");
    assert!(served() == 0 && !file.exists());
    rustgis_plugins::unload("eng-extract");
}

/// A bug while an export lands is said as one, with the file it wrote, and doesn't reach the
/// window (#2008).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_panic_as_an_export_lands_is_an_error_that_names_its_file() {
    use rustgis_analysis::control::Control;
    let mut s = super::world();
    let folder = TempFolder::new("panicked-export");
    let file = folder.0.join("countries.geojson");
    let call = Call::command("share.exportLayer", json!({"layer": "Countries", "path": file.display().to_string()}));
    let (scope, _) = assistant(2008);
    let permit = pending(&s, &scope, &call).allow();
    let read = s.start_scoped_archive_read(scope.clone(), &call, Some(permit)).unwrap().run(&Control::new()).unwrap();
    let (started, wrote) = read.into_export().ok().unwrap();
    let mut wrote = wrote.unwrap();
    wrote.then = Some(Box::new(|_, _| panic!("landing")));
    let said = crate::cmd::exports::export_land(&mut s, started, Ok(wrote)).unwrap_err();
    assert!(said.contains("failed unexpectedly") && said.contains("countries.geojson"), "{said}");
    s.run("map.new", &json!({})).unwrap();
}

/// A declaration can opt an additional command into scoped preparation only deliberately. An
/// export is one by its own declaration.
#[test]
fn scoped_background_read_declarations_have_the_reviewed_ids() {
    let (exports, declared): (Vec<_>, Vec<_>) = crate::cmd::all()
        .into_iter()
        .filter(|command| command.declares_scoped_read())
        .partition(|command| matches!(command.scoped_read, crate::ScopedRead::Export));
    let ids = |commands: Vec<crate::CommandSpec>| {
        let mut ids: Vec<_> = commands.iter().map(|command| command.id).collect();
        ids.sort_unstable();
        ids
    };
    assert_eq!(
        ids(exports),
        [
            "animation.export",
            "data.convert",
            "gp.package",
            "imagery.hostedImagery",
            "imagery.mesh",
            "layer.save",
            "layout.export",
            "map.exportBlock",
            "map.exportOrbit",
            "map.extractTiles",
            "map.package",
            "map.save",
            "offline.package",
            "pg.exportLayer",
            "presentation.export",
            "project.package",
            "report.export",
            "share.analyzeGeoLens",
            "share.export3d",
            "share.exportLayer",
            "share.exportMap",
            "share.exportRaster",
            "share.exportTable",
            "share.geodataService",
            "share.linkChart",
            "share.locator",
            "share.publishGeoLens",
            "share.replaceWebLayer",
            "share.saveWebLinkChart",
            "share.saveWebMap",
            "share.saveWebScene",
            "share.upload",
            "share.webLayer",
            "share.webMap",
            "share.webScene",
            "source.publish",
            "stac.download",
            "time.export",
        ]
    );
    let declared = ids(declared);
    assert_eq!(
        declared,
        [
            "analysis.route",
            "analysis.simulate",
            "data.explore",
            "data.profile",
            "data.similar",
            "edit.addBox",
            "edit.addCircle",
            "edit.addFeature",
            "edit.addPoint",
            "edit.calculateGeometry",
            "edit.fieldTimeZone",
            "edit.paste",
            "edit.previewShapeConversion",
            "edit.traverse",
            "ee.add",
            "ee.composite",
            "ee.renew",
            "identify",
            "info.chart",
            "info.fileLayers",
            "labels.convert",
            "labels.report",
            "layer.pasteSymbology",
            "layer.sizeBy",
            "layer.styleRoads",
            "layer.symbology",
            "map.checkColors",
            "map.reloadTiles",
            "map.repairTiles",
            "map.suggestScaleRanges",
            "raster.gcpFit",
            "raster.georeference",
            "raster.imageGrid",
            "raster.measure",
            "raster.scaled",
            "raster.spectral",
            "stac.addAsset",
            "stac.area",
            "stac.collections",
            "stac.exportScript",
            "stac.search",
            "style.apply",
            "table.statistics",
            "topology.validate",
        ]
    );
}

/// Classes of a ratio are an edit of the map alone, so no access level asks first, and a layer
/// named or left out is classified under the caller's own scope.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn scoped_ratio_classes_need_no_approval_for_a_named_or_omitted_layer() {
    use rustgis_analysis::control::Control;
    let agent = |access| Scope::agent(access, false, "ratio-classes", None, Arc::new(Live(AtomicBool::new(true))));
    for scope in [assistant(4173).0, agent(AgentAccess::Review), agent(AgentAccess::Refuse)] {
        for named in [true, false] {
            let mut s = world();
            let id = s.map().layer_by_name("Countries").unwrap().id;
            s.active_layer = Some(id);
            let mut params = json!({"type": "graduated", "field": "gdp_md", "normalization": "pop_est"});
            if named {
                params["layer"] = json!("Countries");
            }
            let call = Call::command("layer.symbology", params);
            assert!(matches!(s.review(&scope, &call), Outcome::Allowed));
            let read = s.start_scoped_archive_read(scope.clone(), &call, None).unwrap().run(&Control::new()).unwrap();
            crate::cmd::reads::read_land(&mut s, read).unwrap();
            assert_eq!(s.map().layer(id).unwrap().renderer.normalization(), Some("pop_est"));
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn scoped_background_read_keeps_each_callers_routing_rules() {
    use crate::BackgroundCaller::{Assistant, Mcp};
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    use rustgis_map::raster::RasterLayer;

    let mut session = super::world();
    let grid = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
    let mut pixels = Raster::new("Scale", 1, 1, vec![vec![2.0]], grid, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    pixels.in_physical_units = true;
    let scaled = session.map_mut().add_raster("Scale", RasterLayer::from_path(pixels.clone(), "scale.tif"));
    let mut tiled = RasterLayer::from_path(pixels, "tiled.tif");
    tiled.tiled = true;
    session.map_mut().add_raster("Tiled", tiled);
    session.run("style.new", &json!({"layer": "Countries", "name": "Area labels"})).unwrap();
    session.project.styles[0].labels.default.by.text = Some("$area".into());

    // Expected pairs are (Assistant, MCP) from the two adapters before they shared a selector.
    // The native and browser columns check their distinct platform guards.
    let cases = [
        ("identify", json!({"defer": true}), (false, true), (false, true)),
        ("identify", json!({}), (true, true), (true, true)),
        ("raster.scaled", json!({"layer": scaled, "scaled": false}), (true, true), (false, true)),
        ("raster.scaled", json!({"layer": scaled, "scaled": true}), (false, false), (false, false)),
        ("layer.symbology", json!({"type":"graduated", "field":"cases", "normalization":"pop"}), (true, true), (false, false)),
        ("layer.symbology", json!({"type":"graduated", "field":"cases", "normalization":null}), (false, false), (false, false)),
        ("info.fileLayers", json!({"path": "map.gpkg"}), (false, false), (false, false)),
        ("info.fileLayers", json!({"path": "map.lpk"}), (true, true), (false, false)),
        ("style.apply", json!({"layer": "Countries", "name": "Area labels"}), (true, true), (false, false)),
        ("analysis.route", json!({}), (true, true), (false, true)),
        ("stac.search", json!({"intersects": "selection", "buffer": 5}), (true, true), (false, false)),
        ("stac.search", json!({"intersects": "selection"}), (true, true), (false, false)),
        ("stac.search", json!({}), (true, true), (false, false)),
        ("stac.collections", json!({}), (true, true), (false, false)),
        ("stac.addAsset", json!({"url": "https://stac.example/item.json"}), (true, true), (false, false)),
        ("stac.exportScript", json!({"intersects": "selection"}), (false, false), (false, false)),
        ("stac.exportScript", json!({"bbox": [0, 0, 1, 1], "buffer": 5}), (false, false), (false, false)),
        ("stac.area", json!({"path": "area.geojson"}), (true, true), (false, false)),
        ("raster.gcpFit", json!({"points": [[0, 0, 10.0, 45.0], [1, 0, 11.0, 45.0], [0, 1, 10.0, 44.0]]}), (true, true), (false, true)),
        (
            "raster.georeference",
            json!({"layer": "Scale", "transform": "affine", "points": [[0, 0, 10.0, 45.0], [1, 0, 11.0, 45.0], [0, 1, 10.0, 44.0]]}),
            (true, true),
            (false, true),
        ),
    ];
    for (id, params, native, browser) in cases {
        for (target_is_native, expected) in [(true, native), (false, browser)] {
            let actual = (
                session.starts_in_background_on(id, &params, Assistant, target_is_native),
                session.starts_in_background_on(id, &params, Mcp, target_is_native),
            );
            assert_eq!(actual, expected, "{id} {params}, native: {target_is_native}");
        }
    }

    assert!(session.starts_in_background("info.fileLayers", &json!(r#"{"path":"map.lpk"}"#), Mcp));
    assert!(!session.starts_in_background("identify", &json!("[]"), Mcp));
    let empty = Session::new(crate::Project::default());
    assert!(!empty.starts_in_background("identify", &Value::Null, Assistant));
    assert!(empty.starts_in_background("identify", &Value::Null, Mcp));
}
