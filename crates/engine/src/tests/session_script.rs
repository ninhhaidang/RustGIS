//! `project.sessionScript`: the session's work as a script that does it again.
use super::*;
use rustgis_data::loss::LossCode;

/// A folder of its own for one test.
fn folder(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rustgis-session-script-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

const POINTS: &str = r#"{"type":"FeatureCollection","features":[
{"type":"Feature","properties":{"name":"a"},"geometry":{"type":"Point","coordinates":[10,10]}},
{"type":"Feature","properties":{"name":"b"},"geometry":{"type":"Point","coordinates":[20,15]}},
{"type":"Feature","properties":{"name":"c"},"geometry":{"type":"Point","coordinates":[30,-5]}}]}"#;

/// The layers of the active map, with their feature counts.
fn layers(s: &Session) -> Vec<(String, usize)> {
    s.map().layers.iter().map(|l| (l.name.clone(), l.dataset.features.len())).collect()
}

/// A session that adds data, runs a tool, changes a style, exports and reads the export back,
/// written as a script of `run` lines, run in a new session: the same layers with the same
/// features, and the same file. A command that failed is there as a comment, and so is its
/// password, emptied. A file the script writes before it reads it isn't "no longer there".
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_session_script_does_the_session_again_in_a_new_session() {
    let dir = folder("replay");
    let data = dir.join("points.geojson");
    std::fs::write(&data, POINTS).unwrap();
    let out = dir.join("buffers.geojson");
    let mut s = Session::new(Project::default());
    s.run("project.new", &json!({})).unwrap();
    s.run("layer.addData", &json!({"path": data, "name": "Points"})).unwrap();
    s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Points", "distance": 100}})).unwrap();
    s.run("layer.color", &json!({"layer": "Points", "color": "#ff0000"})).unwrap();
    let gone = dir.join("gone.geojson");
    assert!(s.run("layer.addData", &json!({"path": gone, "password": "hunter2"})).is_err());
    let buffers = s.map().layers.last().map(|l| l.name.clone()).unwrap();
    s.run("share.exportLayer", &json!({"layer": buffers, "path": out})).unwrap();
    let written = std::fs::read(&out).unwrap();
    s.run("layer.addData", &json!({"path": out, "name": "Again"})).unwrap();
    let before = layers(&s);
    let color = s.map().layer_by_name("Points").map(|l| format!("{:?}", l.renderer));

    std::fs::remove_file(&out).unwrap();
    let script = s.run("project.sessionScript", &json!({"format": "command"})).unwrap();
    let text = script["text"].as_str().unwrap().to_string();
    assert_eq!(script["fileName"], "Untitled_session.txt", "{script}");
    assert_eq!(script["commands"], 6, "{text}");
    assert_eq!(script["comments"], 1, "{text}");
    // The failed add is a comment saying so, its password emptied.
    assert!(text.contains("# 5. layer.addData (") && text.contains("failed when it ran"), "{text}");
    assert!(text.lines().any(|l| l.starts_with("# layer.addData") && l.contains("gone.geojson")), "{text}");
    assert!(!text.contains("hunter2"), "{text}");
    // Every line that isn't a comment runs.
    assert!(text.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#')).all(|l| !l.contains("gone.geojson")), "{text}");
    assert!(!text.contains("It drew the map"), "a layer export draws no map: {text}");
    assert!(!text.contains("no longer there"), "{text}");
    // A failed add may have changed the project part way: its comment says so.
    assert!(text.contains("anything it changed before it failed isn't changed here"), "{text}");

    // Each line as the `run` tool takes it: a command id, then its parameters as JSON.
    let mut again = Session::new(Project::default());
    for l in text.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#')) {
        let (id, params) = l.split_once(' ').map_or((l, Value::Null), |(id, p)| (id, serde_json::from_str(p).unwrap()));
        again.run(id, &params).unwrap_or_else(|e| panic!("{l}: {e}"));
    }
    assert_eq!(layers(&again), before);
    assert_eq!(again.map().layer_by_name("Points").map(|l| format!("{:?}", l.renderer)), color);
    assert_eq!(std::fs::read(&out).unwrap(), written);

    // As Python: the same commands, each a call of the package's Session.run.
    let python = s.run("project.sessionScript", &json!({})).unwrap()["text"].as_str().unwrap().to_string();
    assert!(python.contains("import rustgis\n\ns = rustgis.Session()\n"), "{python}");
    assert_eq!(python.lines().filter(|l| l.starts_with("s.run(")).count(), 6, "{python}");
    assert!(!python.contains("hunter2"), "{python}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A log that starts in a project already open starts the script by opening its file (when it is
/// known); what the log dropped past its limit is said at the top and as a loss, and a command
/// whose parameters were cut or had a secret taken out is a comment, counted. Logging turned off,
/// even by a script's line, which leaves no entry, is said too.
#[test]
fn a_session_script_says_what_it_leaves_out() {
    use crate::project_log::{LOG_LIMIT, LogEntry};
    let mut s = Session::new(Project::default());
    s.path = Some(std::path::PathBuf::from("/data/Survey.rgis"));
    let entry = |n: usize| LogEntry {
        command: "layer.transparency".into(),
        params: json!({"layer": "Cities", "value": n % 100}),
        ok: true,
        project: "Survey".into(),
        ..Default::default()
    };
    for n in 0..=LOG_LIMIT {
        s.log.push(entry(n));
    }
    s.log.push(LogEntry { partial: true, ..entry(1) });
    let mark = s.notice_mark();
    let script = s.run("project.sessionScript", &json!({"format": "command"})).unwrap();
    let text = script["text"].as_str().unwrap();
    let head: String = text.lines().take(12).collect::<Vec<_>>().join("\n");
    assert!(head.contains("# Not here: 2 oldest entries were dropped past the log's limit of 10000."), "{head}");
    assert!(head.contains("It starts in the project \"Survey\""), "{head}");
    assert!(head.lines().any(|l| l == "project.open {\"path\":\"/data/Survey.rgis\"}"), "{head}");
    assert_eq!(script["comments"], 1);
    assert_eq!(script["commands"], LOG_LIMIT);
    let losses: Vec<String> =
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedSessionCommands)).map(|n| n.text.clone()).collect();
    assert_eq!(losses.len(), 1, "{losses:?}");
    assert!(
        losses.iter().any(|l| l.contains("can't do 3 of") && l.contains("1 are comments") && l.contains("2 are no longer")),
        "{losses:?}"
    );
    // Saved elsewhere since, the file it started from isn't known: the open is left to fill in.
    s.log.push(LogEntry { command: "project.saveAs".into(), params: json!({"path": "/data/Copy.rgis"}), ..entry(0) });
    let text = s.run("project.sessionScript", &json!({"format": "command"})).unwrap()["text"].as_str().unwrap().to_string();
    assert!(text.lines().any(|l| l == "# project.open {\"path\":\"…\"}") && text.contains("its file isn't known"), "{text}");
    // In Python, every line of the call is commented out.
    let python = s.run("project.sessionScript", &json!({})).unwrap()["text"].as_str().unwrap().to_string();
    let open = python.lines().position(|l| l.contains("\"project.open\"")).unwrap();
    assert!(python.lines().skip(open).take_while(|l| !l.contains("fill in")).all(|l| l.starts_with('#')), "{python}");
    // A script the session ran first is its lines: the first of them decides where it starts.
    let mut lines = Session::new(Project::default());
    lines.path = Some(std::path::PathBuf::from("/data/Survey.rgis"));
    lines.log.push(LogEntry {
        command: "script.run".into(),
        params: json!({"script": "# first\nlayer.transparency {\"layer\":\"Cities\",\"value\":50}"}),
        ..entry(0)
    });
    let text = lines.run("project.sessionScript", &json!({"format": "command"})).unwrap()["text"].as_str().unwrap().to_string();
    assert!(text.lines().any(|l| l == "project.open {\"path\":\"/data/Survey.rgis\"}"), "{text}");
    // A log whose first command replaces the project (a template too) starts from nothing.
    let mut template = Session::new(Project::default());
    template.log.push(LogEntry { command: "project.fromTemplate".into(), params: json!({"path": "/t/a.rgistemplate"}), ..entry(0) });
    template.log.push(entry(1));
    let text = template.run("project.sessionScript", &json!({"format": "command"})).unwrap()["text"].as_str().unwrap().to_string();
    assert!(!text.contains("project.open"), "{text}");
    // A clean log says nothing of the kind.
    let mut clean = Session::new(Project::default());
    clean.run("project.new", &json!({})).unwrap();
    clean.run("map.new", &json!({"name": "Second"})).unwrap();
    let mark = clean.notice_mark();
    let text = clean.run("project.sessionScript", &json!({"format": "command"})).unwrap()["text"].as_str().unwrap().to_string();
    assert!(clean.notices_since(mark).iter().all(|n| n.loss().is_none()), "{text}");
    assert!(!text.contains("Not here") && !text.contains("project.open"), "{text}");
    // Turned off, the log says so, and the script.
    clean.run("project.logCommands", &json!({"on": false})).unwrap();
    clean.run("map.new", &json!({"name": "Unseen"})).unwrap();
    clean.run("project.logCommands", &json!({"on": true})).unwrap();
    let mark = clean.notice_mark();
    let text = clean.run("project.sessionScript", &json!({"format": "command"})).unwrap()["text"].as_str().unwrap().to_string();
    assert!(text.contains("turned off here") && !text.contains("Unseen"), "{text}");
    let said: Vec<String> =
        clean.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedSessionCommands)).map(|n| n.text.clone()).collect();
    assert!(said.len() == 1 && said[0].contains("doesn't hold how many") && !said[0].contains(" 0 "), "{said:?}");
    // Turned off by a script's line, it leaves no entry; the log still counts it. Asked for the
    // state it is in, the log says so rather than that it changed; a failed switch is a comment.
    let mut nested = Session::new(Project::default());
    nested.run("project.new", &json!({})).unwrap();
    nested.run("script.run", &json!({"script": "project.logCommands {\"on\":false}"})).unwrap();
    nested.run("map.new", &json!({"name": "Unseen"})).unwrap();
    nested.run("project.logCommands", &json!({"on": true})).unwrap();
    nested.run("project.logCommands", &json!({"on": true})).unwrap();
    assert!(nested.run("project.logCommands", &json!({"on": "off"})).is_err());
    let mark = nested.notice_mark();
    let text = nested.run("project.sessionScript", &json!({"format": "command"})).unwrap()["text"].as_str().unwrap().to_string();
    assert!(text.contains("The log was turned off during the session") && !text.contains("Unseen"), "{text}");
    assert!(text.contains("The session log is on here.") && !text.contains("was turned on here"), "{text}");
    assert!(text.contains("project.logCommands (") && text.contains("failed when it ran"), "{text}");
    assert!(nested.notices_since(mark).iter().any(|n| n.loss() == Some(LossCode::DroppedSessionCommands)), "{text}");
    // Bad parameters are refused before anything is made.
    for p in [json!({"format": "yaml"}), json!({"format": 7}), json!({"path": "/tmp/x.rgis"}), json!({"path": 3})] {
        assert!(clean.run("project.sessionScript", &p).is_err(), "{p}");
    }
    assert!(Session::new(Project::default()).run("project.sessionScript", &json!({})).is_err(), "an empty log has no script");
}

/// An undo or redo after a step the script leaves out, or makes differently, would take back
/// another one: a comment. In the command format every undo is (a script is one undo step). A
/// `script.run`'s lines are written one by one in the command format (a script can't run a
/// script), and as the call it was in Python; a secret in them is taken out as the log takes it.
#[test]
fn a_session_script_keeps_undo_to_the_steps_it_makes() {
    use crate::project_log::LogEntry;
    let mut s = Session::new(Project::default());
    let e =
        |command: &str, params: Value| LogEntry { command: command.into(), params, ok: true, project: "U".into(), ..Default::default() };
    s.log.push(e("project.new", json!({})));
    s.log.push(e("map.new", json!({"name": "First"})));
    s.log.push(e("edit.undo", json!({"step": "New Map"})));
    s.log.push(LogEntry { partial: true, ..e("map.new", json!({"name": "S…"})) });
    s.log.push(e("edit.undo", json!({"step": "New Map"})));
    s.log.push(e("script.run", json!({"script": "map.new {\"name\":\"A\"}\n\n# B next\nmap.new {\"name\":\"B\"}"})));
    let (params, partial) =
        crate::project_log::kept_and_partial(&json!({"script": "layer.addData {\"path\":\"/d/x.geojson\",\"password\":\"hunter2\"}"}));
    s.log.push(LogEntry { partial, ..e("script.run", params) });
    let script = s.run("project.sessionScript", &json!({"format": "command"})).unwrap();
    let text = script["text"].as_str().unwrap().to_string();
    let runs: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#')).collect();
    assert_eq!(runs, ["project.new", "map.new {\"name\":\"First\"}", "map.new {\"name\":\"A\"}", "map.new {\"name\":\"B\"}"], "{text}");
    assert_eq!(script["commands"], 4, "{text}");
    assert!(text.contains("# 3. edit.undo (") && text.contains("a script is one undo step"), "{text}");
    assert!(!text.contains("hunter2"), "{text}");
    let python = s.run("project.sessionScript", &json!({})).unwrap()["text"].as_str().unwrap().to_string();
    assert!(python.contains("s.run(\n    \"script.run\",\n    script="), "{python}");
    assert_eq!(python.lines().filter(|l| l.starts_with("s.run(\"edit.undo\")")).count(), 1, "{python}");
    assert!(python.contains("# 5. edit.undo (") && python.contains("would take back or bring back a different one"), "{python}");
    assert!(!python.contains("hunter2"), "{python}");

    // A script whose lines undo would take back its own lines' step: it is a comment.
    let mut inner = Session::new(Project::default());
    inner.log.push(e("project.new", json!({})));
    inner.log.push(e("script.run", json!({"script": "map.new {\"name\":\"A\"}\nedit.undo"})));
    let text = inner.run("project.sessionScript", &json!({"format": "command"})).unwrap()["text"].as_str().unwrap().to_string();
    assert!(text.lines().all(|l| l.starts_with('#') || !l.contains("edit.undo")), "{text}");
    assert!(text.contains("# 2. script.run (") && text.contains("a script can't run it"), "{text}");
}

/// Only a file that isn't there is "no longer there": one that can't be looked at (on Unix, a path
/// under a file) isn't said to be gone.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_session_script_says_gone_only_of_a_file_that_is_gone() {
    use crate::project_log::LogEntry;
    let dir = folder("gone");
    let file = dir.join("points.geojson");
    std::fs::write(&file, POINTS).unwrap();
    let read = |path: &std::path::Path| LogEntry {
        command: "layer.addData".into(),
        params: json!({"path": path}),
        ok: true,
        project: "G".into(),
        inputs: vec![rustgis_data::provenance::Fingerprint {
            path: path.display().to_string(),
            size: None,
            modified_ns: None,
            sha256: None,
            hash_unavailable: None,
            incomplete: None,
        }],
        ..Default::default()
    };
    let mut s = Session::new(Project::default());
    s.log.push(LogEntry { command: "project.new".into(), ok: true, ..Default::default() });
    s.log.push(read(&file.join("x")));
    s.log.push(read(&dir.join("gone.geojson")));
    let text = s.run("project.sessionScript", &json!({"format": "command"})).unwrap()["text"].as_str().unwrap().to_string();
    // Windows answers "not found" for a path under a file, so only Unix can tell the two apart.
    #[cfg(unix)]
    assert!(!text.contains("x, which is no longer there"), "{text}");
    assert!(text.contains("gone.geojson, which is no longer there"), "{text}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The script reads the session log, which holds the user's own commands: in the user's session
/// an assistant or agent asks for it at every level, as for the log. In an agent's own session (a
/// standalone server's) it is an ordinary file command: Full access runs it, and Project folder
/// writes a new file in the project's folder.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_session_script_asks_in_the_users_session_and_runs_in_an_agents_own() {
    use crate::policy::{AgentAccess, AssistantAccess, Call, Outcome, Revocation, Scope};
    struct Live;
    impl Revocation for Live {
        fn allows(&self, _: crate::policy::Effects) -> bool {
            true
        }
    }
    let dir = folder("policy");
    let mut s = world();
    s.run("project.saveAs", &json!({"path": dir.join("atlas.rgis")})).unwrap();
    s.run("layer.transparency", &json!({"layer": "Cities", "value": 20})).unwrap();
    let agent = |level, users| Scope::agent(AgentAccess::Level(level), users, "a", None, std::sync::Arc::new(Live));
    let read = Call::command("project.sessionScript", json!({}));
    let write = Call::command("project.sessionScript", json!({"path": dir.join("session.py")}));
    for scope in [
        agent(AssistantAccess::Full, true),
        agent(AssistantAccess::ProjectFolder, true),
        Scope::assistant(1, std::sync::Arc::new(Live)).with_access(AssistantAccess::Full),
    ] {
        for call in [&read, &write] {
            assert!(matches!(s.review(&scope, call), Outcome::NeedsApproval(_)));
        }
    }
    let own = agent(AssistantAccess::Full, false);
    assert!(matches!(s.review(&own, &read), Outcome::Allowed));
    let folder_level = agent(AssistantAccess::ProjectFolder, false);
    assert!(matches!(s.review(&folder_level, &write), Outcome::Allowed));
    s.run_scoped(folder_level, &write).unwrap();
    assert!(std::fs::read_to_string(dir.join("session.py")).unwrap().contains("s.run(\n    \"layer.transparency\""));
    // At Ask, asked; a standalone server, which can't ask, refuses.
    assert!(s.run_scoped(agent(AssistantAccess::Ask, false), &write).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}
