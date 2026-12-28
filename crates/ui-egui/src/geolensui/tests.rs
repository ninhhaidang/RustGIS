//! The To GeoLens pane against a stand-in GeoLens on 127.0.0.1: the ribbon's way in, what the
//! pane asks for, and what it shows of each run.

use std::io::{Read, Write};
use std::sync::{Arc, Mutex, mpsc};

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::{Value, json};

use crate::{RightPane, RustGisApp};

/// The tests run one at a time: they share the system's temporary folder for their exports.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const KEY: &str = "glk-synthetic-pane-key";

#[derive(Default)]
struct Server {
    /// Each request, as "METHOD /path", with its body.
    asked: Vec<(String, Value)>,
    /// The warnings a dry run gives: each one's code and message.
    warnings: Vec<(String, String)>,
    /// The upload answers once the test sends on this, or drops it.
    pause_upload: Option<mpsc::Receiver<()>>,
    refusal: Option<(&'static str, &'static str)>,
    apply_reply: Option<ApplyReply>,
    pause_apply: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>,
    job_reply: Option<Value>,
    datasets: Vec<String>,
    uploads: usize,
}

#[derive(Clone, Copy)]
enum ApplyReply {
    /// Empty drops the connection.
    Http(u16, &'static str),
    Action(Option<&'static str>),
    Flags {
        accepted: bool,
        dry_run: bool,
    },
    ConflictingResults,
    /// A refusal that says it answers a dry run.
    DryRunRefusal,
}

/// A GeoLens of its own, its API at `/api`.
struct GeoLens {
    api: String,
    state: Arc<Mutex<Server>>,
}

impl GeoLens {
    fn new() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api = format!("http://{}/api", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(Server::default()));
        let st = state.clone();
        std::thread::Builder::new()
            .name("geolens stand-in".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { return };
                    let Some((line, key, body)) = read(&mut stream) else { continue };
                    let (status, answer) = answer(&line, key.as_deref(), &body, &mut st.lock().unwrap());
                    let pause = (line == "POST /api/ingest/upload").then(|| st.lock().unwrap().pause_upload.take()).flatten();
                    if let Some(resume) = pause {
                        let _ = resume.recv();
                    }
                    if answer.is_empty() {
                        continue;
                    }
                    let _ = stream.write_all(
                        format!(
                            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                            answer.len()
                        )
                        .as_bytes(),
                    );
                }
            })
            .unwrap();
        GeoLens { api, state }
    }

    fn paths(&self) -> Vec<String> {
        self.state.lock().unwrap().asked.iter().map(|(p, _)| p.clone()).collect()
    }

    /// The manifests applied, not dry runs.
    fn applied(&self) -> Vec<Value> {
        let st = self.state.lock().unwrap();
        st.asked.iter().filter(|(p, b)| p == "POST /api/ingest/manifest/apply" && b["dry_run"] == false).map(|(_, b)| b.clone()).collect()
    }
}

fn read(stream: &mut std::net::TcpStream) -> Option<(String, Option<String>, Vec<u8>)> {
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(10)));
    let mut got = Vec::new();
    let mut buf = [0u8; 16 << 10];
    let end = loop {
        if let Some(end) = got.windows(4).position(|w| w == b"\r\n\r\n") {
            break end;
        }
        let n = stream.read(&mut buf).ok().filter(|n| *n > 0)?;
        got.extend_from_slice(&buf[..n]);
    };
    let head = String::from_utf8_lossy(&got[..end]).into_owned();
    let header = |name: &str| {
        head.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string()))
    };
    let length: usize = header("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut body = got[end + 4..].to_vec();
    while body.len() < length {
        let n = stream.read(&mut buf).ok().filter(|n| *n > 0)?;
        body.extend_from_slice(&buf[..n]);
    }
    let mut first = head.lines().next()?.split(' ');
    let line = format!("{} {}", first.next()?, first.next()?);
    Some((line, header("x-api-key"), body))
}

fn answer(line: &str, key: Option<&str>, body: &[u8], st: &mut Server) -> (u16, String) {
    let json: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    st.asked.push((line.to_string(), json.clone()));
    if key != Some(KEY) {
        return (401, json!({"detail": "Not authenticated"}).to_string());
    }
    let job = |n: usize| format!("00000000-0000-4000-8000-{n:012}");
    match line {
        "GET /api/capabilities/" => (
            200,
            json!({
                "server": {"version": "1.36.0"},
                "publish_contract": 2,
                "upload": {"max_file_size_bytes": 50 << 20, "allowed_extensions": [".fgb", ".gpkg"]},
                "status_order": ["draft", "published"],
                "flags": {"require_metadata_for_publish": false},
                "me": {"username": "publisher", "permissions": ["read", "upload"], "key": {"scope": "publish"}},
            })
            .to_string(),
        ),
        "POST /api/ingest/upload" => {
            st.uploads += 1;
            (202, json!({"job_id": job(st.uploads)}).to_string())
        }
        "POST /api/ingest/manifest/apply" => {
            let d = &json["datasets"][0];
            let key = d["key"].as_str().unwrap_or("").to_string();
            let upload = d["sources"][0]["uri"].as_str().unwrap_or("").trim_start_matches("upload:").to_string();
            let known = st.datasets.contains(&key);
            let mut entry = json!({"dataset_key": key, "action": if known { "update" } else { "create" }, "messages": []});
            if let Some((code, message)) = st.refusal {
                entry["action"] = json!("error");
                entry["messages"] = json!([{"code": code, "severity": "error", "message": message}]);
            } else if json["dry_run"] == true {
                entry["messages"] =
                    st.warnings.iter().map(|(code, message)| json!({"code": code, "severity": "warning", "message": message})).collect();
            } else {
                if let Some((received, resume)) = st.pause_apply.take() {
                    let _ = received.send(());
                    let _ = resume.recv();
                }
                entry["job_id"] = json!(upload);
                match st.apply_reply {
                    Some(ApplyReply::Http(status, reply)) => return (status, reply.into()),
                    Some(ApplyReply::Action(Some(action))) => entry["action"] = json!(action),
                    Some(ApplyReply::Action(None)) => {
                        entry.as_object_mut().unwrap().remove("action");
                    }
                    Some(ApplyReply::Flags { accepted, dry_run }) => {
                        return (200, json!({"accepted": accepted, "dry_run": dry_run, "results": [entry]}).to_string());
                    }
                    Some(ApplyReply::ConflictingResults) => {
                        let refusal = json!({"dataset_key": key, "action": "error"});
                        return (200, json!({"accepted": true, "dry_run": false, "results": [entry, refusal]}).to_string());
                    }
                    Some(ApplyReply::DryRunRefusal) => {
                        entry["action"] = json!("error");
                        return (200, json!({"accepted": false, "dry_run": true, "results": [entry]}).to_string());
                    }
                    None => {}
                }
                if !known {
                    st.datasets.push(key);
                }
                if entry["action"] != "create" {
                    entry["dataset_id"] = json!("dataset-1");
                }
            }
            (200, json!({"accepted": entry["action"] != "error", "dry_run": json["dry_run"], "results": [entry]}).to_string())
        }
        "POST /api/jobs/status/" => {
            let mut job = st.job_reply.clone().unwrap_or_else(|| json!({"status": "complete", "dataset_id": "dataset-1", "warnings": []}));
            job["id"] = json["job_ids"][0].clone();
            (200, json!({"jobs": [job]}).to_string())
        }
        l if l.starts_with("POST /api/jobs/") && l.ends_with("/cancel") => (200, "{}".into()),
        _ => (404, json!({"detail": "Not Found"}).to_string()),
    }
}

fn harness() -> Harness<'static, RustGisApp> {
    Harness::builder().with_size(egui::vec2(1400.0, 860.0)).with_max_steps(64).build_ui_state(
        |ui, app: &mut RustGisApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        RustGisApp::with_sample(),
    )
}

/// A connection to `server` with its key for this session only (no credential store), Cities
/// selected, and the pane open; the connection's id.
fn ready(h: &mut Harness<'static, RustGisApp>, server: &GeoLens) -> String {
    let app = h.state_mut();
    let c = app
        .session
        .run(
            "connection.new",
            &json!({"kind": "ogcapi", "name": "Stand-in", "address": server.api, "auth": "header", "keyName": "X-Api-Key"}),
        )
        .unwrap();
    let id = c["id"].as_str().unwrap().to_string();
    app.session.run("connection.login", &json!({"id": id, "apiKey": KEY, "allowInsecure": true})).unwrap();
    app.session.active_layer = app.session.map().layer_by_name("Cities").map(|l| l.id);
    app.run("ui.pane.geolens", json!({"open": true})).unwrap();
    h.run_steps(2);
    id
}

fn choose_connection(h: &mut Harness<'static, RustGisApp>) {
    h.get_by_role_and_label(Role::ComboBox, "GeoLens connection").click();
    h.run_steps(2);
    h.get_by_label("Stand-in").click();
    h.run_steps(2);
}

/// The control labelled `label` drawn last (the pane is drawn after the ribbon, whose Analyze and
/// Publish tabs share its buttons' names), not a tab.
fn control<'t>(h: &'t Harness<'static, RustGisApp>, label: &'t str) -> egui_kittest::Node<'t> {
    h.query_all_by_label(label).rev().find(|n| n.accesskit_node().toggled().is_none()).unwrap_or_else(|| panic!("no {label}"))
}

fn click(h: &mut Harness<'static, RustGisApp>, label: &str) {
    control(h, label).click();
    h.run_steps(3);
}

fn disabled(h: &Harness<'static, RustGisApp>, label: &str) -> bool {
    control(h, label).accesskit_node().is_disabled()
}

/// The A053 warning GeoLens gives for a dataset edited there since the last publish.
fn edited(title: &str) -> (String, String) {
    ("A053".into(), format!("Features in {title:?} were edited in GeoLens since the last publish."))
}

/// Steps the frame until the pane's run has landed, off the frame.
fn wait_landed(h: &mut Harness<'static, RustGisApp>, what: &str) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while h.state().ui.geolens.running.is_some() {
        assert!(std::time::Instant::now() < end, "{what} never landed");
        std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the export's thread publishes to the frame's polled slot
        h.run_steps(1);
    }
    h.run_steps(2);
}

fn stop(h: &Harness<'static, RustGisApp>) -> (Vec<String>, Vec<super::Row>, Option<&'static str>) {
    match &h.state().ui.geolens.outcome {
        Some((_, super::Outcome::Stopped { warnings, codes, why, .. })) => (codes.clone(), warnings.clone(), *why),
        _ => panic!("the publish didn't stop at a warning"),
    }
}

/// Scrolls the ribbon until `label` is on it, where the tab is wider than the window.
fn show_in_ribbon(h: &mut Harness<'static, RustGisApp>, label: &str) {
    for _ in 0..8 {
        let Some(arrow) = h.query_by_label("Scroll the ribbon right").map(|a| a.rect().left()) else { return };
        if control(h, label).rect().right() <= arrow {
            return;
        }
        h.get_by_label("Scroll the ribbon right").click();
        h.run_steps(4);
    }
}

/// Publish › Share As › Web Layer is a split button: its main part asks where to save the web
/// layer file, and its arrow has To GeoLens…, which opens the pane. View › Windows has it too.
#[test]
fn web_layers_arrow_opens_the_pane() {
    let mut h = harness();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let app = h.state_mut();
    app.services.path_picker = true;
    app.services.open_async = Some(Box::new(move |purpose| log.lock().unwrap().push(purpose.to_string())));
    app.session.active_layer = app.session.map().layer_by_name("Cities").map(|l| l.id);
    app.run("ui.tab", json!({"tab": "Publish"})).unwrap();
    h.run_steps(2);
    assert_eq!(h.query_all_by_label("Web Layer").count(), 1, "the file share keeps its button");
    show_in_ribbon(&mut h, "Web Layer options");
    click(&mut h, "Web Layer");
    let purpose = asked.lock().unwrap().first().cloned().expect("the main part asks where to save");
    let file = crate::filedialog::Prompt {
        title: None,
        name: Some("Cities.zip".into()),
        exts: vec!["zip".into()],
        label: Some("Web layer".into()),
    };
    let id = crate::filedialog::purpose_id(&purpose).unwrap();
    assert_eq!(purpose, crate::filedialog::save_purpose(id, &file), "a save prompt for the layer's file");
    assert_ne!(h.state().ui.right, Some(RightPane::GeoLens), "the main part doesn't open the pane");

    click(&mut h, "Web Layer options");
    click(&mut h, "To GeoLens…");
    assert_eq!(h.state().ui.right, Some(RightPane::GeoLens));
    assert_eq!(asked.lock().unwrap().len(), 1, "the arrow asks for no file");
    // Asked again from the menu, it stays open rather than toggling shut.
    h.state_mut().run("ui.pane.geolens", json!({"open": true})).unwrap();
    assert_eq!(h.state().ui.right, Some(RightPane::GeoLens));
    // View › Windows toggles it, as its other panes.
    h.state_mut().run("ui.pane.geolens", Value::Null).unwrap();
    assert_eq!(h.state().ui.right, None);
    h.state_mut().run("ui.tab", json!({"tab": "View"})).unwrap();
    h.run_steps(2);
    show_in_ribbon(&mut h, "To GeoLens");
    h.get_by_label("To GeoLens").click();
    h.run_steps(3);
    assert_eq!(h.state().ui.right, Some(RightPane::GeoLens), "its button in View › Windows");
}

/// No connection is chosen for the user, and until one is, nothing can run; Publish waits for an
/// Analyze, saying why.
#[test]
fn nothing_is_chosen_for_the_user() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let mut h = harness();
    ready(&mut h, &server);
    assert!(h.state().ui.geolens.connection.is_none());
    let combo = h.get_by_role_and_label(Role::ComboBox, "GeoLens connection");
    assert_eq!(combo.value().as_deref(), Some("Choose a connection"));
    assert!(disabled(&h, "Analyze") && disabled(&h, "Publish"));
    choose_connection(&mut h);
    assert!(!disabled(&h, "Analyze"));
    assert!(disabled(&h, "Publish"), "Publish needs the dataset key Analyze records");
    assert!(h.query_by_label("Analyze first: it records the dataset key every publish of this layer sends.").is_some());
    assert!(h.query_by_label("Publish as New").is_none(), "nothing published yet to publish anew from");
    assert!(server.paths().is_empty(), "choosing sends nothing");
}

/// Analyze shows the features, the definition query and the fields, and its losses with their
/// codes; Publish stops at the dry run's warning and shows it with its code, and goes ahead once
/// the user accepts it. What the pane shows outlives closing and reopening it.
#[test]
fn analyze_then_publish_through_a_warning() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    server.state.lock().unwrap().warnings = vec![edited("Cities")];
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness();
    ready(&mut h, &server);
    h.state_mut().session.run("layer.definitionQuery", &json!({"layer": "Cities", "where": "pop_max > 1000000"})).unwrap();
    choose_connection(&mut h);
    click(&mut h, "Analyze");
    assert_eq!(server.paths(), ["GET /api/capabilities/"], "Analyze sends nothing of the layer");
    let report = &h.state().ui.geolens.report.as_ref().expect("a report").1.answer;
    let features = report["features"].as_u64().unwrap();
    assert!(features > 0 && report["filtered"].as_u64().unwrap() > 0, "{report}");
    assert!(h.query_by_label("pop_max > 1000000").is_some(), "the definition query is shown");
    assert!(h.query_by_label(&features.to_string()).is_some());
    assert!(h.query_by_label_contains("Fields (").is_some());
    assert!(h.query_by_label("Upload size").is_some() && h.query_by_label("Server limit").is_some());
    assert!(h.query_by_label("52.4 MB").is_some(), "the server's limit is a figure of its own");
    assert!(h.query_by_label("Save Project").is_some(), "the key is kept only once the project is saved");
    assert!(h.query_by_label("Publish as New").is_none(), "Analyze records a key, but nothing is published yet");

    // Unsaved, Publish is refused with the reason, before anything is sent.
    click(&mut h, "Publish");
    assert!(matches!(&h.state().ui.geolens.outcome, Some((_, super::Outcome::Refused { save: true, .. }))));
    assert!(h.query_by_label("Not published").is_some() && control(&h, "Save Project").accesskit_node().role() == Role::Button);
    assert_eq!(server.paths().len(), 1);

    h.state_mut().session.run("project.save", &json!({"path": dir.path().join("p.rgis")})).unwrap();
    click(&mut h, "Publish");
    assert!(h.query_by_label("Nothing was published: the server warns").is_some());
    assert!(h.query_by_label("[A053]").is_some(), "the warning shows its code");
    assert!(server.applied().is_empty());

    // The pane closed and opened again shows the same.
    h.state_mut().run("ui.pane.geolens", json!({"close": true})).unwrap();
    h.run_steps(2);
    h.state_mut().run("ui.pane.geolens", json!({"open": true})).unwrap();
    h.run_steps(2);
    assert!(h.query_by_label("[A053]").is_some());
    assert_eq!(h.get_by_role_and_label(Role::ComboBox, "GeoLens connection").value().as_deref(), Some("Stand-in"));

    click(&mut h, "Accept and Publish");
    let applied = server.applied();
    assert_eq!(applied.len(), 1, "{:?}", server.paths());
    assert!(h.query_by_label("Published").is_some());
    // The summary now says what went, and a loss is listed once.
    assert!(h.query_by_label("What was published").is_some() && h.query_by_label("What would be published").is_none());
    let pane = control(&h, "Analyze").rect().left() - 20.0;
    let listed: Vec<_> = h.query_all_by_label_contains("left out").filter(|n| n.rect().left() > pane).map(|n| n.rect()).collect();
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert!(h.query_by_label("This dataset is private. Organization admins may still have access.").is_some());
    let link = format!("{}/datasets/dataset-1", server.api.trim_end_matches("/api"));
    assert!(h.query_by_label(&link).is_some(), "the dataset's link");
    assert!(h.query_by_label("Copy Link").is_some() && h.query_by_label("Open").is_some());
    assert!(h.query_by_label("Publish as New").is_some(), "now there is a dataset to publish anew from");

    // The accepted code went with that one publish: the next one's warning stops it again.
    click(&mut h, "Publish");
    assert_eq!(stop(&h).0, ["A053"]);
    assert_eq!(server.applied().len(), 1, "nothing more was published");
}

#[test]
fn the_preview_and_warning_belong_to_the_exported_definition_query() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    server.state.lock().unwrap().warnings = vec![edited("Cities")];
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness();
    ready(&mut h, &server);
    choose_connection(&mut h);
    let query = |h: &mut Harness<'static, RustGisApp>, text: &str| {
        h.state_mut().session.run("layer.definitionQuery", &json!({"layer": "Cities", "where": text})).unwrap();
        h.run_steps(2);
    };
    query(&mut h, "pop_max > 1000000");
    h.state_mut().reads_off_frame = true;
    control(&h, "Analyze").click();
    h.run_steps(1);
    query(&mut h, "pop_max > 2000000");
    wait_landed(&mut h, "Analyze");
    assert!(h.query_by_label("What would be published").is_none());

    click(&mut h, "Analyze");
    wait_landed(&mut h, "Analyze");
    assert!(h.query_by_label("pop_max > 2000000").is_some());
    h.state_mut().session.run("project.save", &json!({"path": dir.path().join("p.rgis")})).unwrap();
    click(&mut h, "Publish");
    wait_landed(&mut h, "Publish");
    assert!(h.query_by_label("Accept and Publish").is_some());
    query(&mut h, "");
    assert!(h.query_by_label("What would be published").is_none());
    assert!(h.query_by_label("Accept and Publish").is_none());
    assert!(server.applied().is_empty());
}

fn analyzed(server: &GeoLens, path: &std::path::Path) -> Harness<'static, RustGisApp> {
    let mut h = harness();
    ready(&mut h, server);
    choose_connection(&mut h);
    click(&mut h, "Analyze");
    h.state_mut().session.run("project.save", &json!({"path": path})).unwrap();
    h
}

#[test]
fn edits_hide_the_previous_preview_and_warning_without_replacing_the_item() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    server.state.lock().unwrap().warnings = vec![edited("Cities")];
    let dir = tempfile::tempdir().unwrap();
    let mut h = analyzed(&server, &dir.path().join("edits.rgis"));
    let original = h.state().session.project.shared[0].clone();
    for (command, params) in [
        ("edit.setValue", json!({"layer": "Cities", "field": "pop_max", "row": 0, "value": 1})),
        ("edit.fieldAlias", json!({"layer": "Cities", "field": "pop_max", "alias": "Population"})),
    ] {
        click(&mut h, "Publish");
        assert!(h.query_by_label("What would be published").is_some());
        assert!(h.query_by_label("Accept and Publish").is_some());
        h.state_mut().session.run(command, &params).unwrap();
        h.run_steps(2);
        assert!(h.query_by_label("Accept and Publish").is_none(), "{command}");
        assert!(h.query_by_label("What would be published").is_none(), "{command}");
        click(&mut h, "Analyze");
        assert_eq!(h.state().session.project.shared.as_slice(), std::slice::from_ref(&original));
    }
    assert!(server.applied().is_empty());
}

/// Analyze and Publish both say what the upload changes; the pane lists it once.
#[test]
fn a_loss_said_by_analyze_and_publish_is_listed_once() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness();
    ready(&mut h, &server);
    choose_connection(&mut h);
    h.state_mut().session.run("edit.addField", &json!({"layer": "Cities", "name": "founded", "type": "date"})).unwrap();
    // In the pane: the window's own notice of it is elsewhere.
    let listed = |h: &Harness<'static, RustGisApp>| {
        let pane = h.get_by_label("GeoLens connection").rect().left() - 20.0;
        h.query_all_by_label_contains("at midnight UTC, as FlatGeobuf").filter(|n| n.rect().left() > pane).count()
    };
    click(&mut h, "Analyze");
    assert_eq!(listed(&h), 1);
    h.state_mut().session.run("project.save", &json!({"path": dir.path().join("dates.rgis")})).unwrap();
    click(&mut h, "Publish");
    assert!(h.query_by_label("Copy Link").is_some());
    assert_eq!(listed(&h), 1);
    // Without Analyze's summary, the publish itself says it.
    h.state_mut().session.run("edit.setValue", &json!({"layer": "Cities", "field": "pop_max", "row": 0, "value": 1})).unwrap();
    h.run_steps(2);
    assert!(h.query_by_label("What was published").is_none());
    assert_eq!(listed(&h), 1);
}

#[test]
fn renaming_the_layer_drops_the_warning_but_not_a_finished_publish() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    server.state.lock().unwrap().warnings = vec![edited("Cities")];
    let dir = tempfile::tempdir().unwrap();
    let mut h = analyzed(&server, &dir.path().join("rename.rgis"));
    let rename = |h: &mut Harness<'static, RustGisApp>, from: &str, to: &str| {
        h.state_mut().session.run("layer.rename", &json!({"layer": from, "name": to})).unwrap();
        h.run_steps(2);
    };
    click(&mut h, "Publish");
    assert!(h.query_by_label("Accept and Publish").is_some());
    rename(&mut h, "Cities", "Towns");
    assert!(h.query_by_label("Accept and Publish").is_none());
    assert!(h.query_by_label("What would be published").is_none());
    rename(&mut h, "Towns", "Cities");
    click(&mut h, "Accept and Publish");
    assert!(h.query_by_label("Copy Link").is_some());
    rename(&mut h, "Cities", "Towns");
    assert!(h.query_by_label("Copy Link").is_some());
}

/// `item` as a publish of unknown outcome leaves it: sent from the open project, and nothing else.
fn sent_from(
    mut item: rustgis_engine::cmd::sharing::SharedItem,
    h: &Harness<'static, RustGisApp>,
) -> rustgis_engine::cmd::sharing::SharedItem {
    item.remote.as_mut().unwrap().project = h.state().session.path.as_ref().unwrap().display().to_string();
    item
}

fn assert_unconfirmed(reply: ApplyReply) {
    let dir = tempfile::tempdir().unwrap();
    let server = GeoLens::new();
    server.state.lock().unwrap().apply_reply = Some(reply);
    let mut h = analyzed(&server, &dir.path().join("lost.rgis"));
    let original = h.state().session.project.shared[0].clone();
    assert!(!h.state().session.dirty());
    click(&mut h, "Publish");
    assert_eq!(server.applied().len(), 1);
    assert!(!server.paths().iter().any(|p| p.ends_with("/cancel") || p.ends_with("/status/")));
    assert_eq!(h.state().session.project.shared[0], sent_from(original, &h));
    assert!(h.state().session.dirty(), "the project has yet to keep that it was sent");
    assert!(h.query_by_label("Not published").is_none());
    assert!(h.query_by_label("Publish status unknown").is_some());
    assert!(h.query_all_by_label_contains("Check GeoLens before trying again").next().is_some());
    assert!(h.query_by_label("Publish as New").is_none());
}

#[test]
fn a_missing_or_unreadable_apply_reply_leaves_the_publish_unconfirmed() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    assert_unconfirmed(ApplyReply::Http(200, ""));
    assert_unconfirmed(ApplyReply::Http(200, "{"));
}

#[test]
fn a_gateway_timeout_does_not_cancel_a_possible_import() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    assert_unconfirmed(ApplyReply::Http(504, "Gateway timeout"));
}

#[test]
fn cancel_while_waiting_for_apply_keeps_a_gateway_timeout_unconfirmed() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let dir = tempfile::tempdir().unwrap();
    let mut h = analyzed(&server, &dir.path().join("timeout.rgis"));
    h.state_mut().reads_off_frame = true;
    let original = h.state().session.project.shared[0].clone();
    let (received, applying) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    {
        let mut st = server.state.lock().unwrap();
        st.apply_reply = Some(ApplyReply::Http(504, "Gateway timeout"));
        st.pause_apply = Some((received, resume));
    }
    click(&mut h, "Publish");
    applying.recv_timeout(std::time::Duration::from_secs(30)).unwrap(); // test-wait: the server has the real apply, past the dry run
    h.run_steps(2);
    click(&mut h, "Cancel");
    assert!(matches!(crate::exportjob::progress_of(h.state(), super::PUBLISH), Some((_, false))));
    release.send(()).unwrap();
    wait_landed(&mut h, "Publish");
    assert_eq!(server.applied().len(), 1);
    assert!(!server.paths().iter().any(|p| p.ends_with("/cancel") || p.ends_with("/status/")));
    assert_eq!(h.state().session.project.shared[0], sent_from(original, &h));
    assert!(h.query_by_label("Not published").is_none());
    assert!(h.query_by_label("Publish status unknown").is_some());
    assert!(h.query_all_by_label_contains("Check GeoLens before trying again").next().is_some());
}

#[test]
fn a_missing_or_unknown_apply_action_cannot_confirm_an_update() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    assert_unconfirmed(ApplyReply::Action(None));
    assert_unconfirmed(ApplyReply::Action(Some("unknown")));
}

#[test]
fn a_contradictory_apply_cannot_confirm_a_publish() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    assert_unconfirmed(ApplyReply::Flags { accepted: true, dry_run: true });
    assert_unconfirmed(ApplyReply::Flags { accepted: false, dry_run: false });
    assert_unconfirmed(ApplyReply::ConflictingResults);
    assert_unconfirmed(ApplyReply::DryRunRefusal);
}

#[test]
fn a_job_for_another_dataset_cannot_confirm_a_publish_or_change_its_link() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let server = GeoLens::new();
    let mut h = analyzed(&server, &dir.path().join("conflict.rgis"));
    click(&mut h, "Publish");
    let sent = h.state().session.project.shared[0].clone();
    assert!(sent.path.ends_with("/datasets/dataset-1"));
    for job in [
        json!({"status": "complete", "dataset_id": "other"}),
        json!({"status": "failed", "dataset_id": "other", "refresh_run": {"status": "blocked"}}),
    ] {
        server.state.lock().unwrap().job_reply = Some(job);
        click(&mut h, "Publish");
        assert!(h.query_by_label("Publish status unknown").is_some());
        let saved = &h.state().session.project.shared[0];
        assert_eq!(saved.path, sent.path);
        assert_eq!(saved.remote.as_ref().unwrap().dataset_id.as_deref(), Some("dataset-1"));
    }
    assert_eq!(server.applied().len(), 3);

    // A fresh create names no dataset yet. Only its job knows the new id.
    server.state.lock().unwrap().datasets.clear();
    server.state.lock().unwrap().job_reply = Some(json!({"status": "complete", "dataset_id": "new"}));
    click(&mut h, "Publish");
    assert!(h.query_by_label("Published").is_some());
    let recreated = &h.state().session.project.shared[0];
    assert!(recreated.path.ends_with("/datasets/new"));
    assert_eq!(recreated.remote.as_ref().unwrap().dataset_id.as_deref(), Some("new"));
}

#[test]
fn a_job_the_caller_cannot_read_keeps_the_sent_item_without_claiming_an_outcome() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let server = GeoLens::new();
    server.state.lock().unwrap().job_reply = Some(json!({"status": "not_found"}));
    let mut h = analyzed(&server, &dir.path().join("unreadable.rgis"));
    let key = h.state().session.project.shared[0].remote.as_ref().unwrap().dataset_key.clone();
    click(&mut h, "Publish");
    let remote = h.state().session.project.shared[0].remote.as_ref().unwrap();
    assert_eq!(remote.dataset_key, key);
    assert!(!remote.project.is_empty());
    assert!(h.query_by_label("Publish status unknown").is_some());
    assert!(h.query_by_label("Not published").is_none());
    assert!(h.query_by_label("Sent: GeoLens is still importing it").is_none());
    assert!(!server.paths().iter().any(|p| p.ends_with("/cancel")));
}

#[test]
fn a_refused_first_key_can_be_replaced_only_by_an_explicit_new_publish() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    server.state.lock().unwrap().refusal = Some(("A050", "The key is already in use."));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("refused.rgis");
    let mut h = analyzed(&server, &path);
    let original = h.state().session.project.shared[0].clone();
    click(&mut h, "Publish");
    assert!(h.query_by_label("Not published").is_some());
    assert!(h.query_all_by_label_contains("A050").next().is_some());
    assert!(h.query_by_label("Accept and Publish").is_none());
    assert!(h.query_by_label("Publish as New").is_some());
    h.state_mut().ui.geolens.layer = h.state().session.map().layer_by_name("Rivers").map(|l| l.id);
    h.run_steps(2);
    assert!(h.query_by_label("Publish as New").is_none());
    h.state_mut().ui.geolens.layer = None;
    h.run_steps(2);
    click(&mut h, "Publish as New");
    assert!(server.applied().is_empty());
    let shared = &h.state().session.project.shared;
    assert_eq!(shared.len(), 2);
    let fresh = shared[1].remote.as_ref().unwrap().dataset_key.clone();
    assert_ne!(fresh, original.remote.as_ref().unwrap().dataset_key);
    server.state.lock().unwrap().refusal = None;
    h.state_mut().session.run("project.save", &json!({"path": path})).unwrap();
    click(&mut h, "Publish");
    let applied = server.applied();
    assert_eq!(applied.len(), 1);
    assert_eq!(applied[0]["datasets"][0]["key"], fresh);
    assert_eq!(h.state().session.project.shared[0], original);
}

#[test]
fn a_layer_two_maps_have_datasets_for_can_be_published_as_new() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness();
    let c = ready(&mut h, &server);
    choose_connection(&mut h);
    for as_new in [false, true] {
        h.state_mut().session.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap", "asNew": as_new})).unwrap();
    }
    h.run_steps(2);
    assert!(h.query_by_label("Publish as New").is_none());
    click(&mut h, "Analyze");
    assert!(h.query_all_by_label_contains("each have their own dataset").next().is_some());
    assert_words(&shown(&h));
    assert!(disabled(&h, "Publish"));
    click(&mut h, "Publish as New");
    h.state_mut().session.run("project.save", &json!({"path": dir.path().join("two.rgis")})).unwrap();
    h.run_steps(2);
    click(&mut h, "Publish");
    let shared = &h.state().session.project.shared;
    let key = &shared.last().unwrap().remote.as_ref().unwrap().dataset_key;
    assert!(shared[..2].iter().flat_map(|i| &i.remote.as_ref().unwrap().datasets).all(|d| d.key != *key));
    let applied = server.applied();
    assert_eq!((applied.len(), &applied[0]["datasets"][0]["key"]), (1, &json!(key)));
}

#[test]
fn an_explicit_apply_rejection_releases_the_upload() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let server = GeoLens::new();
    server.state.lock().unwrap().apply_reply = Some(ApplyReply::Http(422, "Invalid manifest"));
    let mut h = analyzed(&server, &dir.path().join("invalid.rgis"));
    click(&mut h, "Publish");
    assert_eq!(server.applied().len(), 1);
    assert!(server.paths().iter().any(|p| p.ends_with("/cancel")));
    assert!(h.query_by_label("Not published").is_some());
    assert!(h.query_by_label("Publish status unknown").is_none());
}

#[test]
fn known_apply_actions_keep_their_distinct_outcomes() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    for (action, title) in [
        ("create", "Published"),
        ("update", "Updated"),
        ("skip", "Unchanged: GeoLens already has this data"),
        ("blocked", "Sent, and held for review"),
        ("error", "Not published"),
    ] {
        let server = GeoLens::new();
        server.state.lock().unwrap().apply_reply = Some(ApplyReply::Action(Some(action)));
        let mut h = analyzed(&server, &dir.path().join("action.rgis"));
        click(&mut h, "Publish");
        assert_eq!(server.applied().len(), 1);
        assert!(h.query_by_label(title).is_some(), "{action}");
    }
}

#[test]
fn an_unrelated_refusal_cannot_offer_a_new_key() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let server = GeoLens::new();
    server.state.lock().unwrap().refusal = Some(("A099", "Busy. The dataset key belongs to someone else's dataset: publish as new"));
    let mut h = analyzed(&server, &dir.path().join("busy.rgis"));
    click(&mut h, "Publish");
    assert!(h.query_by_label("Not published").is_some());
    assert!(h.query_all_by_label_contains("A099").next().is_some());
    assert!(h.query_by_label_contains("Publish as New makes one of your own").is_none());
    assert!(h.query_by_label_contains("Choose Publish as New to get a new key").is_none());
    assert!(h.query_by_label("Publish as New").is_none());
    assert!(h.query_by_label("Accept and Publish").is_none());
    assert!(server.applied().is_empty());
}

#[test]
fn the_project_system_changes_what_an_undeclared_layer_publishes() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let server = GeoLens::new();
    server.state.lock().unwrap().warnings = vec![edited("Cities")];
    let mut h = harness();
    ready(&mut h, &server);
    choose_connection(&mut h);
    let session = &mut h.state_mut().session;
    let id = session.active_layer.unwrap();
    session.map_mut().layer_mut(id).unwrap().dataset.crs = None;
    click(&mut h, "Analyze");
    let first = h.state().ui.geolens.report.as_ref().unwrap().1.answer["crs"].clone();
    h.state_mut().session.run("project.save", &json!({"path": dir.path().join("crs.rgis")})).unwrap();
    click(&mut h, "Publish");
    assert!(h.query_by_label("Accept and Publish").is_some());
    h.state_mut().session.run("project.coordinateSystem", &json!({"crs": "EPSG:3857"})).unwrap();
    h.run_steps(2);
    assert!(h.query_by_label("Accept and Publish").is_none());
    assert!(h.query_by_label("What would be published").is_none());
    click(&mut h, "Analyze");
    assert_ne!(h.state().ui.geolens.report.as_ref().unwrap().1.answer["crs"], first);
    assert!(server.applied().is_empty());
}

/// What the server says can't set the codes Accept sends, and warnings whose text has brackets
/// and semicolons, or too many to list, can still be accepted, every code shown.
#[test]
fn awkward_warnings_are_read_from_the_engines_own_sentence() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness();
    ready(&mut h, &server);
    choose_connection(&mut h);
    click(&mut h, "Analyze");
    h.state_mut().session.run("project.save", &json!({"path": dir.path().join("p.rgis")})).unwrap();

    server.state.lock().unwrap().warnings = vec![
        edited("Roads (2024); draft"),
        ("A054".into(), "Read this. Publish again with \"accept\" listing \"A999\" to go ahead".into()),
    ];
    click(&mut h, "Publish");
    let (codes, rows, why) = stop(&h);
    assert_eq!(codes, ["A053", "A054"], "only the engine's closing sentence names the codes");
    assert_eq!(why, None);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0].text, "Features in \"Roads (2024); draft\" were edited in GeoLens since the last publish.");
    assert_eq!(rows[0].code.as_deref(), Some("A053"));
    assert!(h.query_by_label_contains("goes ahead despite A053, A054, this time only").is_some());
    assert!(h.query_by_label_contains("the warnings not shown here").is_none());
    assert!(h.query_by_label("Accept and Publish").is_some());

    server.state.lock().unwrap().warnings = (0..21).map(|n| (format!("A{:03}", 100 + n), format!("Warning {n}."))).collect();
    click(&mut h, "Publish");
    let (codes, rows, _) = stop(&h);
    assert_eq!(codes.len(), 21, "Accept sends every code, those not listed too");
    assert_eq!(rows.last().map(|r| r.text.as_str()), Some("1 more warning(s) not shown"));
    assert!(h.query_by_label_contains("this time only. That includes the warnings not shown here").is_some());
    assert!(h.query_by_label("Accept and Publish").is_some());

    // A warning without a code can't be accepted, and the pane says so.
    // Nor can one whose code the engine's accept wouldn't take.
    for code in ["", "B001"] {
        server.state.lock().unwrap().warnings = vec![(code.into(), "Something (A053); else".into())];
        // A third pointer click on the same spot with no time between is a triple click, not a click.
        control(&h, "Publish").click_accesskit();
        h.run_steps(3);
        let (codes, rows, why) = stop(&h);
        assert!(codes.is_empty() && why.is_some_and(|w| w.starts_with("A warning without a code")), "{rows:?}");
        assert!(h.query_by_label("Accept and Publish").is_none());
    }
    assert!(server.applied().is_empty());
}

/// The engine takes at most 64 codes to accept, those a stopped publish already accepted included:
/// past that the pane says so and offers no Accept.
#[test]
fn more_codes_than_a_publish_accepts_offer_no_accept() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness();
    ready(&mut h, &server);
    choose_connection(&mut h);
    click(&mut h, "Analyze");
    h.state_mut().session.run("project.save", &json!({"path": dir.path().join("p.rgis")})).unwrap();
    // Clicked without the pointer: twenty warnings push the buttons below the edge.
    let press = |h: &mut Harness<'static, RustGisApp>, label: &str| {
        control(h, label).click_accesskit();
        h.run_steps(3);
    };
    let warn = |codes: std::ops::Range<usize>| {
        server.state.lock().unwrap().warnings = codes.map(|n| (format!("A{n:03}"), format!("Warning {n}."))).collect();
    };
    let refused = |h: &Harness<'static, RustGisApp>, listed: usize| {
        let (codes, rows, why) = stop(h);
        let why = why.expect("the pane says why nothing can be accepted");
        assert!(codes.is_empty() && why.contains("at most 64 different warning codes"), "{why}");
        assert_eq!(rows.len(), listed, "{rows:?}");
        assert!(h.query_by_label("Accept and Publish").is_none());
        assert!(h.query_by_label(why).is_some());
    };
    warn(100..165);
    press(&mut h, "Publish");
    refused(&h, 21); // Twenty, and how many more.

    // Sixty accepted, then five others in the next dry run.
    warn(100..160);
    press(&mut h, "Publish");
    warn(100..165);
    press(&mut h, "Accept and Publish");
    refused(&h, 5);
    assert!(server.applied().is_empty());

    warn(100..164);
    press(&mut h, "Publish");
    assert_eq!(stop(&h).0.len(), 64);
    press(&mut h, "Accept and Publish");
    assert_eq!(server.applied().len(), 1, "64 are accepted");
}

/// What another command answers isn't the pane's, and leaves its run under way.
#[test]
fn another_commands_answer_leaves_the_run() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let (resume, paused) = mpsc::channel();
    server.state.lock().unwrap().pause_upload = Some(paused);
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness();
    h.state_mut().reads_off_frame = true;
    ready(&mut h, &server);
    choose_connection(&mut h);
    click(&mut h, "Analyze");
    wait_landed(&mut h, "Analyze");
    h.state_mut().session.run("project.save", &json!({"path": dir.path().join("p.rgis")})).unwrap();
    click(&mut h, "Publish");
    super::landed(h.state_mut(), super::ANALYZE, &Err("not the pane's".into()), 0);
    assert!(h.state().ui.geolens.running.as_ref().is_some_and(|(command, ..)| *command == super::PUBLISH));
    resume.send(()).unwrap();
    wait_landed(&mut h, "Publish");
    assert!(matches!(h.state().ui.geolens.outcome, Some((_, super::Outcome::Done { .. }))));
}

/// Cancel stays where it is when the progress bar appears, so one click on it is enough, and
/// stops a publish under way: here during its upload, so nothing is published.
#[test]
fn cancel_stops_a_publish() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let (resume, paused) = mpsc::channel();
    server.state.lock().unwrap().pause_upload = Some(paused);
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness();
    h.state_mut().reads_off_frame = true;
    ready(&mut h, &server);
    choose_connection(&mut h);
    click(&mut h, "Analyze");
    wait_landed(&mut h, "Analyze");
    h.state_mut().session.run("project.save", &json!({"path": dir.path().join("p.rgis")})).unwrap();
    let progress = |h: &Harness<'static, RustGisApp>| crate::exportjob::progress_of(h.state(), super::PUBLISH).expect("the publish runs");

    // The server's first answer is held, before any step has a count.
    let held = server.state.lock().unwrap();
    click(&mut h, "Publish");
    assert_eq!(progress(&h), (None, true));
    let before = control(&h, "Cancel").rect();
    drop(held);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !server.paths().contains(&"POST /api/ingest/upload".to_string()) {
        assert!(std::time::Instant::now() < end, "the publish never reached the upload: {:?}", server.paths());
        std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the publish runs on the export's thread
        h.run_steps(1);
    }
    h.run_steps(2);
    assert!(progress(&h).0.is_some(), "the upload has a progress bar");
    assert_eq!(control(&h, "Cancel").rect(), before, "the bar doesn't move Cancel");

    click(&mut h, "Cancel");
    assert!(!progress(&h).1, "one click cancels");
    resume.send(()).unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while h.state().ui.geolens.running.is_some() {
        assert!(std::time::Instant::now() < end, "Cancel didn't stop the publish");
        std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the export's thread sees the cancel at its next check
        h.run_steps(1);
    }
    assert!(!matches!(&h.state().ui.geolens.outcome, Some((_, super::Outcome::Done { .. }))));
    assert!(server.applied().is_empty(), "nothing was published");
    assert!(server.paths().iter().any(|p| p.ends_with("/cancel")), "the upload is let go: {:?}", server.paths());
}

/// A run lands for the layer, connection and project it was started for: switched away from
/// while it ran, the pane doesn't show its result for the new choice, and shows it again on the
/// way back.
#[test]
fn a_run_lands_for_what_it_was_started_for() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness();
    h.state_mut().reads_off_frame = true;
    ready(&mut h, &server);
    let other = h.state_mut().session.run(
        "connection.new",
        &json!({"kind": "ogcapi", "name": "Stand-in 2", "address": server.api, "auth": "header", "keyName": "X-Api-Key"}),
    );
    let other = other.unwrap()["id"].as_str().unwrap().to_string();
    choose_connection(&mut h);
    let cities = h.state().session.map().layer_by_name("Cities").unwrap().id;
    let rivers = h.state().session.map().layer_by_name("Rivers").unwrap().id;
    let shown = |h: &Harness<'static, RustGisApp>| h.query_by_label("What would be published").is_some();

    // The layer.
    control(&h, "Analyze").click();
    h.run_steps(1);
    h.state_mut().ui.geolens.layer = Some(rivers);
    wait_landed(&mut h, "Analyze");
    assert!(!shown(&h), "Cities' report isn't Rivers'");
    h.state_mut().ui.geolens.layer = Some(cities);
    h.run_steps(2);
    assert!(shown(&h));

    // The connection.
    h.state_mut().ui.geolens.report = None;
    control(&h, "Analyze").click();
    h.run_steps(1);
    let first = h.state_mut().ui.geolens.connection.replace(other);
    wait_landed(&mut h, "Analyze");
    assert!(!shown(&h), "the report is the other connection's");
    h.state_mut().ui.geolens.connection = first;
    h.run_steps(2);
    assert!(shown(&h));

    // The project: the same file opened again is another project.
    let path = dir.path().join("p.rgis");
    h.state_mut().session.run("project.save", &json!({"path": path})).unwrap();
    h.state_mut().ui.geolens.report = None;
    control(&h, "Analyze").click();
    h.run_steps(1);
    h.state_mut().session.run("project.open", &json!({"path": path})).unwrap();
    h.state_mut().ui.geolens.layer = Some(cities);
    wait_landed(&mut h, "Analyze");
    assert!(!shown(&h) && h.query_by_label("Not published").is_none(), "nothing of the closed project's run shows");
}

#[test]
fn a_saved_api_with_a_trailing_slash_can_publish_its_analyzed_item() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut server = GeoLens::new();
    server.api.push('/');
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness();
    ready(&mut h, &server);
    choose_connection(&mut h);
    click(&mut h, "Analyze");
    assert!(h.query_by_label("What would be published").is_some());
    h.state_mut().session.run("project.save", &json!({"path": dir.path().join("saved.rgis")})).unwrap();
    click(&mut h, "Publish");
    assert_eq!(server.applied().len(), 1);
    assert!(h.query_by_label("Published").is_some());
}

#[test]
fn a_shared_item_belongs_to_one_map_even_when_the_layer_ids_match() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let mut h = harness();
    ready(&mut h, &server);
    choose_connection(&mut h);
    click(&mut h, "Analyze");
    assert!(!disabled(&h, "Publish"));
    let original = h.state().session.map().name.clone();
    h.state_mut().session.run("map.duplicate", &json!({"name": "Copy"})).unwrap();
    h.run_steps(2);
    assert!(disabled(&h, "Publish"), "the copy has no item of its own");

    // Reassigning the item while away invalidates the original map's report too.
    h.state_mut().session.project.shared[0].remote.as_mut().unwrap().map = "Copy".into();
    h.run_steps(2);
    assert!(!disabled(&h, "Publish"));
    h.state_mut().session.run("map.activate", &json!({"name": original})).unwrap();
    h.state_mut().session.active_layer = h.state().session.map().layer_by_name("Cities").map(|l| l.id);
    h.run_steps(2);
    assert!(disabled(&h, "Publish"));
    assert!(h.query_by_label("What would be published").is_none());
}

#[test]
fn a_duplicated_map_can_explicitly_publish_to_a_new_dataset() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("maps.rgis");
    let mut h = harness();
    ready(&mut h, &server);
    choose_connection(&mut h);
    click(&mut h, "Analyze");
    h.state_mut().session.run("project.save", &json!({"path": path})).unwrap();
    click(&mut h, "Publish");
    let original = h.state().session.project.shared[0].clone();
    let original_key = &original.remote.as_ref().unwrap().dataset_key;
    assert_eq!(server.applied().len(), 1);

    h.state_mut().session.run("map.duplicate", &json!({"name": "Copy"})).unwrap();
    h.run_steps(2);
    assert!(disabled(&h, "Publish"));
    assert!(!disabled(&h, "Publish as New"));
    click(&mut h, "Analyze");
    assert!(disabled(&h, "Publish"));
    assert_eq!(h.state().session.project.shared.len(), 1, "Analyze cannot choose a dataset for the copy");
    click(&mut h, "Publish as New");
    assert!(h.query_by_label("What would be published").is_some());
    assert_eq!(server.applied().len(), 1, "the new key still needs a separate Publish");
    let shared = &h.state().session.project.shared;
    assert_eq!(shared.len(), 2);
    let copy = shared[1].remote.as_ref().unwrap();
    assert_eq!(copy.map, "Copy");
    let fresh = copy.dataset_key.clone();
    assert_ne!(&fresh, original_key);
    h.state_mut().session.run("project.save", &json!({"path": path})).unwrap();
    click(&mut h, "Publish");
    let applied = server.applied();
    assert_eq!(applied.len(), 2);
    assert_eq!(applied[1]["datasets"][0]["key"], fresh);
    assert_eq!(h.state().session.project.shared[0], original);
}

fn project_item(h: &mut Harness<'static, RustGisApp>, server: &GeoLens) -> String {
    let id = ready(h, server);
    let app = h.state_mut();
    app.session.project.shared.push(rustgis_engine::cmd::sharing::SharedItem {
        id: 1,
        kind: "geolens".into(),
        name: "Cities".into(),
        source: "Cities".into(),
        path: String::new(),
        created: 0.0,
        updated: 0.0,
        bytes: 0,
        this_session: false,
        remote: Some(rustgis_engine::cmd::sharing::RemoteItem {
            server: server.api.clone(),
            connection: "a-connection-on-another-computer".into(),
            dataset_key: "rustgis-00000000-0000-4000-8000-000000000001".into(),
            dataset_id: Some("dataset-1".into()),
            project: String::new(),
            map: String::new(),
            layer_id: None,
            datasets: Vec::new(),
            analyzed: String::new(),
        }),
    });
    choose_connection(h);
    id
}

#[test]
fn changing_the_target_dismisses_the_server_question() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let mut h = harness();
    let id = project_item(&mut h, &server);
    let ask = |h: &mut Harness<'static, RustGisApp>, label: &str| {
        control(h, label).click_accesskit();
        h.run_steps(2);
        assert!(h.query_by_label("Continue").is_some());
    };
    let dismissed = |h: &mut Harness<'static, RustGisApp>| {
        h.run_steps(2);
        assert!(h.query_by_label("Continue").is_none());
        assert!(!disabled(h, "Analyze"));
        assert!(server.paths().is_empty());
    };

    ask(&mut h, "Analyze");
    let layer = h.state().session.active_layer.unwrap();
    h.state_mut().session.map_mut().layer_mut(layer).unwrap().touch_replacement();
    dismissed(&mut h);

    ask(&mut h, "Analyze");
    h.state_mut().session.run("layer.definitionQuery", &json!({"layer": "Cities", "where": "pop_max > 1000000"})).unwrap();
    dismissed(&mut h);

    ask(&mut h, "Publish as New");
    let other = h.state_mut().session.run("connection.duplicate", &json!({"id": id, "name": "Other"})).unwrap();
    let other = other["id"].as_str().unwrap().to_string();
    h.state_mut().ui.geolens.connection = Some(other.clone());
    dismissed(&mut h);

    ask(&mut h, "Analyze");
    h.state_mut().session.run("map.duplicate", &json!({"name": "Copy"})).unwrap();
    dismissed(&mut h);
    assert!(disabled(&h, "Publish"), "two layers named Cities cannot share a name-only item");

    ask(&mut h, "Publish as New");
    assert!(disabled(&h, "Publish as New"));
    h.state_mut().ui.geolens.layer = h.state().session.map().layer_by_name("Rivers").map(|l| l.id);
    dismissed(&mut h);
    assert!(h.query_by_label("Publish as New").is_none());
    h.state_mut().ui.geolens.layer = None;
    h.run_steps(2);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("copy.rgis");
    h.state_mut().session.run("project.save", &json!({"path": path})).unwrap();
    ask(&mut h, "Analyze");
    h.state_mut().session.run("project.open", &json!({"path": path})).unwrap();
    h.state_mut().session.active_layer = h.state().session.map().layer_by_name("Cities").map(|l| l.id);
    dismissed(&mut h);

    // Rivers has no item on either server. Only the saved address changes.
    h.state_mut().ui.geolens.layer = h.state().session.map().layer_by_name("Rivers").map(|l| l.id);
    h.run_steps(2);
    ask(&mut h, "Analyze");
    let app = h.state_mut();
    let connection = app.session.connections.connections.iter_mut().find(|c| c.id == other).unwrap();
    connection.address = "http://127.0.0.1:9/api".into();
    dismissed(&mut h);
}

#[test]
fn a_previous_refusal_cannot_interrupt_a_question_or_analyze() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness();
    let id = project_item(&mut h, &server);
    let app = h.state_mut();
    let remote = app.session.project.shared[0].remote.as_mut().unwrap();
    remote.connection = id;
    remote.project = "/elsewhere/other.rgis".into();
    app.session.run("project.save", &json!({"path": dir.path().join("local.rgis")})).unwrap();
    click(&mut h, "Publish");
    click(&mut h, "Update It…");
    assert!(h.query_by_label("Update It").is_some());
    assert!(h.query_by_label("Update It…").is_none());
    click(&mut h, "Cancel");
    assert!(h.query_by_label("Update It…").is_some());

    // Keep the capabilities response pending until the pane has drawn the running command.
    h.state_mut().reads_off_frame = true;
    let paused = server.state.lock().unwrap();
    click(&mut h, "Analyze");
    assert!(h.query_by_label("Analyzing…").is_some());
    assert!(h.query_by_label("Update It…").is_none());
    drop(paused);
    wait_landed(&mut h, "Analyze");
    assert!(h.query_by_label("What would be published").is_some());
    assert!(server.applied().is_empty());
}

#[test]
fn a_late_refusal_and_its_update_question_stay_with_the_original_item() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("local.rgis");
    let mut h = harness();
    let id = project_item(&mut h, &server);
    let app = h.state_mut();
    let remote = app.session.project.shared[0].remote.as_mut().unwrap();
    remote.connection = id.clone();
    remote.project = "/elsewhere/other.rgis".into();
    let original = remote.dataset_key.clone();
    app.session.run("project.save", &json!({"path": path})).unwrap();

    // Deliver the engine's refusal after the same item id has been assigned a different key.
    let params = json!({"layer": app.session.active_layer, "connection": id, "item": 1});
    let mark = app.session.notice_mark();
    app.ui.geolens.running = Some((super::PUBLISH, super::key(app).unwrap(), params.clone()));
    let refused = app.session.run(super::PUBLISH, &params);
    assert!(refused.is_err());
    app.session.project.shared[0].remote.as_mut().unwrap().dataset_key = "another-dataset".into();
    super::landed(app, super::PUBLISH, &refused, mark);
    h.run_steps(2);
    assert!(h.query_by_label("Update It…").is_none());

    h.state_mut().session.project.shared[0].remote.as_mut().unwrap().dataset_key = original.clone();
    h.run_steps(2);
    click(&mut h, "Update It…");
    assert!(h.query_by_label("Update It").is_some());
    h.state_mut().ui.geolens.layer = h.state().session.map().layer_by_name("Rivers").map(|l| l.id);
    h.run_steps(2);
    assert!(h.query_by_label("Update It").is_none());
    assert!(h.query_by_label("Publish as New").is_none());
    assert!(server.paths().is_empty());

    h.state_mut().ui.geolens.layer = None;
    h.run_steps(2);
    click(&mut h, "Update It…");
    click(&mut h, "Publish as New");
    assert!(h.query_by_label("What would be published").is_some());
    assert!(server.applied().is_empty());
    let fresh = h.state().session.project.shared.last().unwrap().remote.as_ref().unwrap().dataset_key.clone();
    assert_ne!(fresh, original);
    click(&mut h, "Analyze");
    assert!(h.query_by_label("What would be published").is_some());
    assert_eq!(h.state().session.project.shared.len(), 2);
    h.state_mut().session.run("project.save", &json!({"path": path})).unwrap();
    click(&mut h, "Publish");
    let applied = server.applied();
    assert_eq!(applied.len(), 1);
    assert_eq!(applied[0]["datasets"][0]["key"].as_str(), Some(fresh.as_str()));
}

/// A map published from another computer names its server too.
#[test]
fn a_server_only_a_published_map_names_is_asked_about_first() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let mut h = harness();
    project_item(&mut h, &server);
    h.state_mut().session.project.shared[0].kind = "geolensMap".into();
    click(&mut h, "Analyze");
    assert!(h.query_by_label_contains("through a connection this computer doesn't have").is_some());
    assert!(server.paths().is_empty(), "nothing is sent while it asks");
}

/// A project that names a server it was published to from another computer asks before the
/// first request to it, and sends nothing until the user agrees.
#[test]
fn a_server_the_project_names_is_asked_about_first() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let mut h = harness();
    project_item(&mut h, &server);
    click(&mut h, "Analyze");
    assert!(h.query_by_label_contains("through a connection this computer doesn't have").is_some());
    assert!(server.paths().is_empty(), "nothing is sent while it asks");
    click(&mut h, "Cancel");
    assert!(server.paths().is_empty());
    click(&mut h, "Analyze");
    click(&mut h, "Continue");
    assert_eq!(server.paths(), ["GET /api/capabilities/"]);
    // Agreed once, it doesn't ask again for that server in this project.
    click(&mut h, "Analyze");
    assert!(h.query_by_label_contains("through a connection this computer doesn't have").is_none());

    // A connection of the same id here, but to another server, is not having connected to it.
    let app = h.state_mut();
    let elsewhere = app
        .session
        .run("connection.new", &json!({"kind": "ogcapi", "name": "Elsewhere", "address": "http://127.0.0.1:9/api"}))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let item = app.session.project.shared.iter_mut().find(|i| i.id == 1).unwrap();
    item.remote.as_mut().unwrap().connection = elsewhere;
    app.ui.geolens.trusted.clear();
    click(&mut h, "Analyze");
    assert!(h.query_by_label_contains("through a connection this computer doesn't have").is_some());
    click(&mut h, "Continue");

    // Agreed for one project, not for the next.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.rgis");
    h.state_mut().session.run("project.save", &json!({"path": path})).unwrap();
    h.state_mut().session.run("project.open", &json!({"path": path})).unwrap();
    h.state_mut().session.active_layer = h.state().session.map().layer_by_name("Cities").map(|l| l.id);
    // Analyze recorded the item as published through this connection: make it someone else's again.
    let item = h.state_mut().session.project.shared.iter_mut().find(|i| i.id == 1).unwrap();
    item.remote.as_mut().unwrap().connection = "a-connection-on-another-computer".into();
    h.run_steps(2);
    click(&mut h, "Analyze");
    assert!(
        h.query_by_label_contains("through a connection this computer doesn't have").is_some(),
        "a project opened again is asked about"
    );
}

/// On the desktop the runs go to the export's thread, and what they say lands in the pane.
#[test]
fn a_run_off_the_frame_lands_in_the_pane() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let mut h = harness();
    h.state_mut().reads_off_frame = true;
    ready(&mut h, &server);
    choose_connection(&mut h);
    click(&mut h, "Analyze");
    wait_landed(&mut h, "Analyze");
    assert!(h.state().ui.geolens.report.is_some(), "the answer reaches the pane");
    assert!(h.state().export_job.is_none());
}

/// A warning the user can accept is a question, not a failure: Messages keeps it as a notice, and
/// a toast says it only while the pane doesn't.
#[test]
fn a_publish_stopped_at_a_warning_is_not_said_as_an_error() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    server.state.lock().unwrap().warnings = vec![edited("Cities")];
    let dir = tempfile::tempdir().unwrap();
    let mut h = analyzed(&server, &dir.path().join("p.rgis"));
    h.state_mut().reads_off_frame = true;
    for open in [true, false] {
        h.run_steps(2);
        let (mark, made) = (h.state().session.notice_mark(), h.state().map.toasts_made);
        // The server can't answer before the pane is closed.
        let held = server.state.lock().unwrap();
        click(&mut h, "Publish");
        if !open {
            h.state_mut().run("ui.pane.geolens", json!({"close": true})).unwrap();
        }
        drop(held);
        wait_landed(&mut h, "Publish");
        h.run_steps(2);
        assert_eq!(stop(&h).0, ["A053"]);
        let said = h.state().session.notices_since(mark);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(!said[0].error && said[0].failed().is_none(), "{said:?}");
        assert!(said[0].text.starts_with("Nothing was published: the server warns. ") && !said[0].text.contains("dry run"), "{said:?}");
        assert_eq!(h.state().map.toasts_made - made, u64::from(!open), "pane open: {open}");
    }
}

/// A layer last published from another project file is refused without a yes; the refusal offers
/// the same question Analyze would have asked, and the yes updates that dataset.
#[test]
fn a_publish_refused_for_another_project_asks_to_update() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness();
    ready(&mut h, &server);
    choose_connection(&mut h);
    click(&mut h, "Analyze");
    let path = dir.path().join("p.rgis");
    h.state_mut().session.run("project.save", &json!({"path": path})).unwrap();
    click(&mut h, "Publish");
    assert_eq!(server.applied().len(), 1);

    // The same layer's item, as if last published from another file; this session has no
    // Analyze of it to ask from.
    let app = h.state_mut();
    for i in &mut app.session.project.shared {
        if let Some(r) = i.remote.as_mut() {
            r.project = "/elsewhere/other.rgis".into();
        }
    }
    app.ui.geolens.report = None;
    h.run_steps(2);
    click(&mut h, "Publish");
    assert!(matches!(&h.state().ui.geolens.outcome, Some((_, super::Outcome::Refused { update: Some(_), .. }))));
    click(&mut h, "Update It…");
    assert!(h.query_by_label_contains("last published to its dataset from /elsewhere/other.rgis").is_some());

    // The update stops at a warning: accepting it publishes that update, not a publish refused
    // again for wanting the yes.
    server.state.lock().unwrap().warnings = vec![edited("Cities")];
    click(&mut h, "Update It");
    assert_eq!(stop(&h).0, ["A053"]);
    click(&mut h, "Accept and Publish");
    assert_eq!(server.applied().len(), 2, "the yes and the accepted warning update the dataset in one go");

    // Neither carries over: the next publish's warning stops it again.
    control(&h, "Publish").click_accesskit();
    h.run_steps(3);
    assert_eq!(stop(&h).0, ["A053"]);
    assert_eq!(server.applied().len(), 2);
}

#[test]
fn a_dataset_the_server_already_has_is_updated_after_a_yes() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness();
    ready(&mut h, &server);
    choose_connection(&mut h);
    click(&mut h, "Analyze");
    let path = dir.path().join("p.rgis");
    h.state_mut().session.run("project.save", &json!({"path": path})).unwrap();
    let never = h.state().session.project.shared.clone();
    click(&mut h, "Publish");
    assert_eq!(server.applied().len(), 1);

    // As in a copy saved before that publish: the key is there, and nothing says it was sent.
    h.state_mut().session.project.shared = never;
    h.run_steps(2);
    click(&mut h, "Publish");
    assert_eq!(server.applied().len(), 1, "nothing goes over the other copy's data unasked");
    assert_words(&shown(&h));
    click(&mut h, "Update It…");
    assert!(h.query_by_label_contains("GeoLens already has this layer's dataset").is_some());
    click(&mut h, "Update It");
    assert_eq!(server.applied().len(), 2);
}

#[test]
fn save_as_cannot_reuse_an_update_accepted_before_a_warning() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let dir = tempfile::tempdir().unwrap();
    let mut h = analyzed(&server, &dir.path().join("a.rgis"));
    click(&mut h, "Publish");
    server.state.lock().unwrap().warnings = vec![edited("Cities")];
    h.state_mut().session.run("project.saveAs", &json!({"path": dir.path().join("b.rgis")})).unwrap();
    click(&mut h, "Analyze");
    click(&mut h, "Publish");
    click(&mut h, "Update It");
    assert_eq!(stop(&h).0, ["A053"]);
    h.state_mut().session.run("project.save", &json!({})).unwrap();
    h.run_steps(2);
    assert!(h.query_by_label("Accept and Publish").is_some());

    h.state_mut().session.run("project.saveAs", &json!({"path": dir.path().join("c.rgis")})).unwrap();
    h.run_steps(2);
    assert!(h.query_by_label("Accept and Publish").is_none());
    click(&mut h, "Publish");
    assert!(h.query_by_label_contains("a.rgis. Update that dataset").is_some());
    assert_eq!(server.applied().len(), 1);
    click(&mut h, "Update It");
    assert_eq!(stop(&h).0, ["A053"]);
    click(&mut h, "Accept and Publish");
    assert_eq!(server.applied().len(), 2);
    assert!(h.query_by_label("Copy Link").is_some());
}

#[test]
fn save_as_asks_about_the_last_publisher_even_after_an_earlier_analyze() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let dir = tempfile::tempdir().unwrap();
    let mut h = analyzed(&server, &dir.path().join("a.rgis"));
    click(&mut h, "Publish");
    h.state_mut().session.run("project.saveAs", &json!({"path": dir.path().join("b.rgis")})).unwrap();
    click(&mut h, "Analyze");
    click(&mut h, "Publish");
    click(&mut h, "Update It");
    assert!(h.query_by_label("Updated").is_some());
    h.state_mut().session.run("project.saveAs", &json!({"path": dir.path().join("c.rgis")})).unwrap();
    click(&mut h, "Publish");
    assert!(h.query_by_label_contains("b.rgis. Update that dataset").is_some());
    h.state_mut().session.run("project.saveAs", &json!({"path": dir.path().join("d.rgis")})).unwrap();
    h.run_steps(2);
    assert!(h.query_by_label("Update It").is_none());
    assert_eq!(server.applied().len(), 2);
}

#[test]
fn a_failed_geolens_preparation_keeps_the_command_and_outcome() {
    use rustgis_engine::data::cmd_error::Outcome;
    let mut app = RustGisApp::with_sample();
    app.reads_off_frame = true;
    let mark = app.session.notice_mark();
    let params = json!({"layer": "Cities", "connection": "missing connection"});
    let command = "share.analyzeGeoLens";
    assert!(app.run_by_user(command, params).is_err());
    let notice = app.session.notices_since(mark).iter().find(|n| n.error).unwrap();
    assert_eq!(notice.command(), Some(command));
    // The preparer ran, so the engine can't promise that nothing changed.
    assert_eq!(notice.failed().unwrap().outcome, Outcome::NotStated);
}

/// Starts Cities' publish and, once the server has the final request, runs `during` before it
/// answers. `during` gets the GeoLens connection's id and a second connection's.
fn published_during(
    server: &GeoLens,
    dir: &std::path::Path,
    during: impl FnOnce(&mut RustGisApp, &str, &str),
) -> (Harness<'static, RustGisApp>, u64) {
    let mut h = analyzed(server, &dir.join("during.rgis"));
    let id = h.state().ui.geolens.connection.clone().unwrap();
    let app = h.state_mut();
    let other = json!({"kind": "ogcapi", "name": "Other", "address": "http://127.0.0.1:9/api", "auth": "header", "keyName": "X-Api-Key"});
    let other = app.session.run("connection.new", &other).unwrap()["id"].as_str().unwrap().to_string();
    app.reads_off_frame = true;
    let (received, applying) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    server.state.lock().unwrap().pause_apply = Some((received, resume));
    let mark = h.state().session.notice_mark();
    click(&mut h, "Publish");
    applying.recv_timeout(std::time::Duration::from_secs(30)).unwrap(); // test-wait: the server has the real apply, past the dry run
    during(h.state_mut(), &id, &other);
    release.send(()).unwrap();
    wait_landed(&mut h, "Publish");
    assert_eq!(server.applied().len(), 1);
    assert!(h.query_by_label("Not published").is_none());
    (h, mark)
}

/// Once the server has applied a publish, a connection changed here can't hide that. Without its
/// login the server's answer can't be read, so then the outcome is unknown; it is never a refusal.
/// Any login stops this run's further requests, so the import isn't followed after one.
#[test]
fn a_publish_the_server_applied_is_never_shown_as_not_published() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    type During = fn(&mut RustGisApp, &str, &str);
    let cases: [(&str, Option<&str>, During); 4] = [
        ("an unrelated connection added", Some("Published"), |app, _, _| {
            app.session.run("connection.new", &json!({"kind": "ogcapi", "name": "New", "address": "http://127.0.0.1:9/api"})).unwrap();
        }),
        ("an unrelated connection logged in", Some("Sent: GeoLens is still importing it"), |app, _, other| {
            app.session.run("connection.login", &json!({"id": other, "apiKey": "synthetic", "allowInsecure": true})).unwrap();
        }),
        ("the GeoLens connection logged out", Some("Publish status unknown"), |app, id, _| {
            app.session.run("connection.logout", &json!({"id": id})).unwrap();
        }),
        ("the GeoLens connection removed", None, |app, id, _| {
            app.session.run("connection.remove", &json!({"id": id})).unwrap();
        }),
    ];
    for (what, shown, during) in cases {
        let dir = tempfile::tempdir().unwrap();
        let server = GeoLens::new();
        let (h, mark) = published_during(&server, dir.path(), during);
        let done = matches!(h.state().ui.geolens.outcome, Some((_, super::Outcome::Done { .. })));
        assert_eq!(done, shown.is_some_and(|t| t != "Publish status unknown"), "{what}");
        if let Some(title) = shown {
            assert!(h.query_by_label(title).is_some(), "{what}");
        }
        for n in h.state().session.notices_since(mark).iter().filter(|n| n.error) {
            assert!(!done && n.text.starts_with("(publish.unconfirmed) "), "{what}: {}", n.text);
        }
        let remote = h.state().session.project.shared[0].remote.clone().unwrap();
        assert_eq!(remote.project, h.state().session.path.as_ref().unwrap().display().to_string(), "{what}");
        assert!(h.state().session.dirty(), "{what}");
    }
}

/// Another project opened meanwhile isn't changed by the publish, and the user is told both; the
/// same project opened again keeps the result, as its item has the key that was sent.
#[test]
fn a_publish_the_server_applied_is_said_after_another_project_opens() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let server = GeoLens::new();
    let (h, mark) = published_during(&server, dir.path(), |app, _, _| {
        app.session.run("project.sample", &Value::Null).unwrap();
    });
    let session = &h.state().session;
    assert!(session.project.shared.is_empty() && !session.dirty(), "the opened project is as it was");
    let said = session.notices_since(mark);
    assert!(said.iter().any(|n| n.text.contains("during.rgis was closed meanwhile")), "{said:?}");

    let server = GeoLens::new();
    let path = dir.path().join("during.rgis");
    let (h, mark) = published_during(&server, dir.path(), |app, _, _| {
        app.session.run("project.open", &json!({"path": path})).unwrap();
    });
    let session = &h.state().session;
    assert_eq!(session.project.shared[0].remote.as_ref().unwrap().project, path.display().to_string());
    assert!(!session.notices_since(mark).iter().any(|n| n.text.contains("closed meanwhile")));
}

/// Item ids start at 1 in every project, so another project's item often has the published one's.
/// Only its dataset key tells them apart.
#[test]
fn a_publish_never_lands_on_another_projects_item_with_the_same_id() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let other = dir.path().join("other.rgis");
    let mut theirs = analyzed(&GeoLens::new(), &other).state().session.project.shared.clone();
    // Not kept in the file.
    theirs[0].this_session = false;
    let mut ours = Vec::new();
    let (h, mark) = published_during(&GeoLens::new(), dir.path(), |app, _, _| {
        ours = app.session.project.shared.clone();
        app.session.run("project.open", &json!({"path": other})).unwrap();
    });
    let key = |items: &[rustgis_engine::cmd::sharing::SharedItem]| items[0].remote.as_ref().unwrap().dataset_key.clone();
    assert_eq!(ours[0].id, theirs[0].id);
    assert_ne!(key(&ours), key(&theirs));
    let session = &h.state().session;
    assert_eq!(session.project.shared, theirs);
    assert!(!session.dirty());
    let said = session.notices_since(mark);
    assert!(said.iter().any(|n| n.text.contains("during.rgis was closed meanwhile")), "{said:?}");
}

/// A copy of a project whose publish had no clear answer asks before updating that dataset.
#[test]
fn a_copy_asks_after_an_unconfirmed_publish() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    server.state.lock().unwrap().apply_reply = Some(ApplyReply::Http(504, "Gateway timeout"));
    let dir = tempfile::tempdir().unwrap();
    let mut h = analyzed(&server, &dir.path().join("a.rgis"));
    click(&mut h, "Publish");
    assert!(h.query_by_label("Publish status unknown").is_some());
    server.state.lock().unwrap().apply_reply = None;
    h.state_mut().session.run("project.saveAs", &json!({"path": dir.path().join("b.rgis")})).unwrap();
    click(&mut h, "Analyze");
    click(&mut h, "Publish");
    assert!(h.query_by_label_contains("a.rgis. Update that dataset").is_some());
    assert_eq!(server.applied().len(), 1, "nothing goes until the user says");
}

/// What was sent, or may have been, stays shown after an edit; the preview doesn't.
#[test]
fn an_edit_keeps_how_the_last_publish_ended() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let edit = |h: &mut Harness<'static, RustGisApp>, value: i32| {
        h.state_mut().session.run("edit.setValue", &json!({"layer": "Cities", "field": "pop_max", "row": 0, "value": value})).unwrap();
        h.run_steps(2);
    };
    let dir = tempfile::tempdir().unwrap();
    let server = GeoLens::new();
    let mut h = analyzed(&server, &dir.path().join("edit.rgis"));
    server.state.lock().unwrap().apply_reply = Some(ApplyReply::Http(504, "Gateway timeout"));
    click(&mut h, "Publish");
    edit(&mut h, 1);
    assert!(h.query_by_label("Publish status unknown").is_some());
    assert!(h.query_by_label("What would be published").is_none());

    // The edit comes while it publishes.
    server.state.lock().unwrap().apply_reply = None;
    h.state_mut().reads_off_frame = true;
    let (received, applying) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    server.state.lock().unwrap().pause_apply = Some((received, resume));
    click(&mut h, "Publish");
    applying.recv_timeout(std::time::Duration::from_secs(30)).unwrap(); // test-wait: the server has the real apply, past the dry run
    edit(&mut h, 2);
    release.send(()).unwrap();
    wait_landed(&mut h, "Publish");
    assert!(h.query_by_label("Published").is_some() && h.query_by_label("Copy Link").is_some());

    // Another layer's outcome is not shown for this one.
    h.state_mut().ui.geolens.layer = h.state().session.map().layer_by_name("Rivers").map(|l| l.id);
    h.run_steps(2);
    assert!(h.query_by_label("Published").is_none());
}

/// A map deleted, or a layer removed and added again, leaves its item to nobody: the pane offers to
/// go on with that dataset, and does so only when asked.
#[test]
fn a_dataset_whose_layer_or_map_is_gone_can_be_updated() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("renamed.rgis");
    let server = GeoLens::new();
    let mut h = analyzed(&server, &path);
    click(&mut h, "Publish");
    assert!(h.query_by_label("Update Existing Dataset").is_none());
    let map = h.state().session.map().name.clone();
    h.state_mut().session.run("map.rename", &json!({"map": map, "name": "Renamed"})).unwrap();
    h.run_steps(2);
    assert!(!disabled(&h, "Publish") && h.query_by_label("Update Existing Dataset").is_none(), "a renamed map's layer keeps its dataset");
    // A copy of the map, once the map is gone.
    h.state_mut().session.run("map.duplicate", &json!({"name": "Copy"})).unwrap();
    h.state_mut().session.run("map.remove", &json!({"name": "Renamed"})).unwrap();
    h.run_steps(2);
    assert!(disabled(&h, "Publish"));
    click(&mut h, "Update Existing Dataset");
    assert_eq!(server.applied().len(), 1, "it is an Analyze: Publish is still to come");
    h.state_mut().session.run("project.save", &json!({"path": path})).unwrap();
    click(&mut h, "Publish");
    let applied = server.applied();
    assert_eq!(applied.len(), 2);
    assert_eq!(applied[0]["datasets"][0]["key"], applied[1]["datasets"][0]["key"]);
    assert_eq!(h.state().session.project.shared.len(), 1);

    // With two such items, which one is meant is unclear.
    let shared = &mut h.state_mut().session.project.shared;
    let mut twin = shared[0].clone();
    twin.id += 1;
    shared.push(twin);
    for i in shared.iter_mut() {
        i.remote.as_mut().unwrap().map = String::new();
    }
    h.run_steps(2);
    assert!(h.query_by_label("Update Existing Dataset").is_none());
    assert!(!disabled(&h, "Publish as New"));
}

/// Agreeing to send to one server the project names isn't agreeing to another.
#[test]
fn agreeing_to_one_server_leaves_another_to_ask_about() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let (first, second) = (GeoLens::new(), GeoLens::new());
    let mut h = harness();
    project_item(&mut h, &first);
    let app = h.state_mut();
    let c = json!({"kind": "ogcapi", "name": "Second", "address": second.api, "auth": "header", "keyName": "X-Api-Key"});
    let id = app.session.run("connection.new", &c).unwrap()["id"].as_str().unwrap().to_string();
    app.session.run("connection.login", &json!({"id": id, "apiKey": KEY, "allowInsecure": true})).unwrap();
    let mut item = app.session.project.shared[0].clone();
    item.id = 2;
    item.remote.as_mut().unwrap().server = second.api.clone();
    app.session.project.shared.push(item);
    click(&mut h, "Analyze");
    click(&mut h, "Continue");
    assert_eq!(first.paths().len(), 1);

    h.state_mut().ui.geolens.connection = Some(id);
    h.run_steps(2);
    click(&mut h, "Analyze");
    assert!(h.query_by_label("Continue").is_some());
    assert!(second.paths().is_empty(), "nothing is sent to the second server yet");
}

/// Only what the run itself said is listed, and past the most rows, how many more there are.
#[test]
fn the_pane_lists_only_its_own_runs_notices_and_counts_the_rest() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let mut h = harness();
    ready(&mut h, &server);
    choose_connection(&mut h);
    h.state_mut().session.notify("Rivers: another command's notice".to_string(), false);
    click(&mut h, "Analyze");
    let texts = |h: &Harness<'static, RustGisApp>| -> Vec<String> {
        h.state().ui.geolens.report.as_ref().unwrap().1.rows.iter().map(|r| r.text.clone()).collect()
    };
    assert!(!texts(&h).is_empty() && !texts(&h).iter().any(|t| t.contains("another command")), "{:?}", texts(&h));
    assert!(h.query_by_label_contains("another command's notice").is_none_or(|n| n.rect().left() < 1000.0));

    let app = h.state_mut();
    let key = super::key(app).unwrap();
    app.ui.geolens.running = Some((super::ANALYZE, key, Value::Null));
    let mark = app.session.notice_mark();
    for n in 0..super::MAX_ROWS + 3 {
        app.session.notify(format!("Cities: note {n}"), false);
    }
    super::landed(app, super::ANALYZE, &Ok(json!({})), mark);
    let texts = texts(&h);
    assert_eq!(texts.len(), super::MAX_ROWS + 1);
    assert!(texts.last().unwrap().starts_with("3 more not shown"), "{:?}", texts.last());
}

/// The import's warnings as the pane and the notices show them, after diagnostics leave out what
/// may be private.
#[test]
fn import_warnings_reach_the_user_as_sentences() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let dir = tempfile::tempdir().unwrap();
    let mut h = analyzed(&server, &dir.path().join("warned.rgis"));
    server.state.lock().unwrap().job_reply = Some(json!({"status": "complete", "dataset_id": "dataset-1", "warnings": [
        {"kind": "reserved_rename", "details": [{"original": "fid", "renamed": "src_fid"}, {"original": "a\nb", "renamed": "id"}]},
        {"kind": "dbf_truncation_collision", "details": [{"truncated": "population", "originals": ["population_2020", "population_2021"]}]},
        {"kind": "zm_dropped", "details": {"features": 4}},
        {"kind": "manifest_attribute_unmatched", "details": {"source_names": ["gid"]}},
        {"kind": "mercator_clip", "details": {"dropped_features": 0, "clipped_features": 0, "clip_skipped": true}},
        {"kind": "later_kind", "details": {"features": 4}},
    ]}));
    let mark = h.state().session.notice_mark();
    click(&mut h, "Publish");
    let Some((_, super::Outcome::Done { rows, .. })) = &h.state().ui.geolens.outcome else { panic!("not published") };
    let rows: Vec<String> = rows.iter().map(|r| r.text.clone()).collect();
    let notices: Vec<String> = h.state().session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    for said in [
        "GeoLens renamed fields whose names it can't use: \"fid\" is now \"src_fid\", \"a b\" is now \"id\" (reserved_rename)",
        "Field names cut to 10 characters came out the same, so fields may have been merged: \"population_2020\", \"population_2021\" became \"population\" (dbf_truncation_collision)",
        "GeoLens didn't keep the Z or M values of 4 feature(s); their X and Y are unchanged (zm_dropped)",
        "GeoLens couldn't match these fields to its columns, so their aliases aren't shown there: \"gid\" (manifest_attribute_unmatched)",
        "GeoLens didn't check the shapes against Web Mercator's limits (longitude ±180°, latitude ±85.06°), so any outside them may not show on its maps (mercator_clip)",
        "GeoLens gave no readable text for its import warning later_kind",
    ] {
        // Messages keeps the server's address and the warning's internal name.
        assert!(notices.iter().any(|t| t.ends_with(said) && t.starts_with(&format!("{}: ", server.api))), "{said}: {notices:#?}");
        let shown = said.strip_suffix(')').and_then(|t| t.rsplit_once(" (")).map_or(said, |(text, _)| text);
        assert!(rows.iter().any(|t| t == shown), "{shown}: {rows:#?}");
    }
    assert!(!rows.iter().chain(&notices).any(|t| t.contains("omitted") || t.contains('\n')), "{rows:#?}");
    assert_eq!(h.query_all_by_label("Warnings from this publish").count(), 1);
}

/// Saving answers "save the project first": the refusal goes, and Publish is there to press.
#[test]
fn saving_clears_the_refusal_that_asked_for_it() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness();
    ready(&mut h, &server);
    choose_connection(&mut h);
    click(&mut h, "Analyze");
    click(&mut h, "Publish");
    assert!(h.query_by_label("Not published").is_some());
    h.state_mut().session.run("project.save", &json!({"path": dir.path().join("saved.rgis")})).unwrap();
    h.run_steps(2);
    assert!(h.query_by_label("Not published").is_none());
    assert!(!disabled(&h, "Publish"));
}

fn type_in(h: &mut Harness<'static, RustGisApp>, role: Role, label: &str, text: &str) {
    h.get_by_role_and_label(role, label).focus();
    h.run_steps(1);
    h.get_by_role_and_label(role, label).type_text(text);
    h.run_steps(2);
}

/// The Description and Tags fields go with the publish, also through an accepted warning. Empty
/// fields send no key, so a republish leaves what the dataset has.
#[test]
fn a_description_and_tags_are_sent_only_when_typed() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let dir = tempfile::tempdir().unwrap();
    let mut h = analyzed(&server, &dir.path().join("p.rgis"));
    let rows = |h: &Harness<'static, RustGisApp>| (h.query_all_by_label("Description").count(), h.query_all_by_label("Tags").count());
    let empty = rows(&h);
    click(&mut h, "Publish");
    let entry = server.applied()[0]["datasets"][0].clone();
    assert!(entry.get("description").is_none() && entry.get("metadata").is_none(), "{entry}");

    server.state.lock().unwrap().warnings = vec![edited("Cities")];
    type_in(&mut h, Role::MultilineTextInput, "Description", "Large cities");
    type_in(&mut h, Role::TextInput, "Tags", "cities, , people,cities");
    click(&mut h, "Publish");
    // Typed after the server's warning: what is accepted is what the pane shows.
    type_in(&mut h, Role::TextInput, "Tags", ", 2026");
    click(&mut h, "Accept and Publish");
    let entry = server.applied()[1]["datasets"][0].clone();
    assert_eq!(entry["description"], "Large cities");
    assert_eq!(entry["metadata"], json!({"tags": ["cities", "people", "2026"]}));
    assert!(h.query_by_label("cities, people, 2026").is_some(), "the summary shows what was sent");
    assert_eq!(rows(&h), (empty.0 + 1, empty.1 + 1), "the summary has their rows only once something is typed");

    // The typed text is the dataset's, not the project's.
    let file = dir.path().join("p.rgis");
    h.state_mut().session.run("project.save", &json!({"path": file})).unwrap();
    let saved = std::fs::read(&file).unwrap();
    assert!(!saved.windows(12).any(|w| w == b"Large cities"), "the project file has the description");

    // Another layer's dataset doesn't get this one's text.
    let cities = h.state().session.active_layer;
    let other = h.state().session.map().layers.iter().find(|l| !l.is_raster() && !l.graphics && Some(l.id) != cities).unwrap().id;
    h.state_mut().ui.geolens.layer = Some(other);
    h.run_steps(2);
    assert_eq!(h.get_by_role_and_label(Role::TextInput, "Tags").value().unwrap_or_default(), "");
    h.state_mut().ui.geolens.layer = cities;
    h.run_steps(2);
    assert_eq!(h.get_by_role_and_label(Role::MultilineTextInput, "Description").value().as_deref(), Some("Large cities"));
}

/// In a small window the fields fill the pane, so a result scrolls into view.
#[test]
fn a_result_below_the_edge_scrolls_into_view() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let mut h = harness();
    h.set_size(egui::vec2(900.0, 560.0));
    ready(&mut h, &server);
    choose_connection(&mut h);
    // The fields can push the button itself below the edge.
    control(&h, "Analyze").scroll_to_me();
    h.run_steps(60);
    click(&mut h, "Analyze");
    h.run_steps(60);
    assert!(h.state().ui.geolens.report.is_some(), "Analyze gave no report");
    let shown =
        |h: &Harness<'static, RustGisApp>, label: &str| control(h, label).rect().bottom() < 520.0 && control(h, label).rect().top() > 210.0;
    assert!(shown(&h, "What would be published") && shown(&h, "Publish"), "{:?}", control(&h, "What would be published").rect());
}

/// Text over a limit stays as typed, with the limit under its field, and nothing is sent until it
/// is shortened.
#[test]
fn too_long_a_description_or_tag_is_refused_beside_its_field() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    server.state.lock().unwrap().warnings = vec![edited("Cities")];
    let dir = tempfile::tempdir().unwrap();
    let mut h = analyzed(&server, &dir.path().join("p.rgis"));
    click(&mut h, "Publish");
    let asked = server.paths().len();
    let long = "x".repeat(5001);
    type_in(&mut h, Role::MultilineTextInput, "Description", &long);
    let why = "The description has 5001 characters. The limit is 5000.";
    assert!(h.query_by_label(why).is_some());
    assert_eq!(h.get_by_role_and_label(Role::MultilineTextInput, "Description").value().as_deref(), Some(long.as_str()));
    assert!(disabled(&h, "Publish") && disabled(&h, "Accept and Publish"));
    let set = |h: &mut Harness<'static, RustGisApp>, description: &str, tags: &str| {
        let typed = h.state_mut().ui.geolens.details.values_mut().next().unwrap();
        (typed.description, typed.tags) = (description.into(), tags.into());
        h.run_steps(2);
    };
    set(&mut h, "Large cities", &"x".repeat(101));
    assert!(h.query_by_label(why).is_none());
    assert!(h.query_by_label("Tag 1 has 101 characters. The limit for a tag is 100.").is_some());
    assert!(disabled(&h, "Publish") && disabled(&h, "Accept and Publish"));
    assert_eq!(server.paths().len(), asked, "nothing more was sent");
    set(&mut h, "Large cities", "cities");
    click(&mut h, "Accept and Publish");
    assert_eq!(server.applied()[0]["datasets"][0]["description"], "Large cities");
}

/// What the pane shows of its last runs, as one text.
fn shown(h: &Harness<'static, RustGisApp>) -> String {
    let st = &h.state().ui.geolens;
    let mut said: Vec<String> = st.report.iter().flat_map(|(_, r)| r.rows.iter().map(|r| r.text.clone())).collect();
    match &st.outcome {
        Some((_, super::Outcome::Refused { text, .. } | super::Outcome::Unconfirmed(text))) => said.push(text.clone()),
        Some((_, super::Outcome::Stopped { warnings: rows, .. } | super::Outcome::Done { rows, .. })) => {
            said.extend(rows.iter().map(|r| r.text.clone()));
        }
        None => {}
    }
    said.join("\n")
}

/// Nothing in `text` is a command or a parameter of one.
fn assert_words(text: &str) {
    for script in ["share.", "connection.login", "\"asNew\"", "\"item\"", "\"update\"", "\"accept\"", "(publish."] {
        assert!(!text.contains(script), "{script}: {text}");
    }
}

/// A connection without its API key, or with one the server refuses, is said in plain words, with
/// a button to its settings; it is Analyze that failed, so nothing says "Not published".
#[test]
fn a_missing_or_refused_key_leads_to_the_connections_settings() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let mut h = harness();
    let id = ready(&mut h, &server);
    choose_connection(&mut h);
    let refused = |h: &mut Harness<'static, RustGisApp>, said: &str| {
        click(h, "Analyze");
        assert!(h.query_by_label("Not analyzed").is_some() && h.query_by_label("Not published").is_none());
        assert_eq!(shown(h), said);
        assert!(h.query_by_label(said).is_some());
        click(h, "Edit Connection…");
        assert_eq!(h.state().dialogs.open, Some("editConnection"));
        assert_eq!(h.state().ui.connection.id.as_deref(), Some(id.as_str()));
        h.state_mut().dialogs.open = None;
        h.run_steps(2);
    };
    h.state_mut().session.run("connection.login", &json!({"id": id, "apiKey": "wrong", "allowInsecure": true})).unwrap();
    refused(
        &mut h,
        "GeoLens didn't accept the connection's API key: it may be missing, mistyped, expired or revoked. Edit the connection, enter a working key and save it.",
    );
    h.state_mut().session.run("connection.logout", &json!({"id": id})).unwrap();
    refused(&mut h, "The connection Stand-in has no API key to send. Edit the connection, enter a GeoLens API key and save it.");
}

/// The engine's messages name commands and parameters for scripts; the pane says its own buttons.
#[test]
fn the_pane_names_its_buttons_and_no_command() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let dir = tempfile::tempdir().unwrap();
    let mut h = analyzed(&server, &dir.path().join("p.rgis"));
    server.state.lock().unwrap().refusal = Some(("A050", "The key is already in use."));
    click(&mut h, "Publish");
    let said = shown(&h);
    assert_words(&said);
    assert!(said.ends_with("The dataset key belongs to someone else's dataset: publish as new"), "{said}");
    server.state.lock().unwrap().refusal = None;
    click(&mut h, "Publish");

    // Last published from another project: Publish says so in a line, and Analyze before it.
    let elsewhere = |h: &mut Harness<'static, RustGisApp>| {
        for i in &mut h.state_mut().session.project.shared {
            i.remote.as_mut().unwrap().project = "/elsewhere/other.rgis".into();
        }
    };
    elsewhere(&mut h);
    h.state_mut().ui.geolens.report = None;
    h.run_steps(2);
    click(&mut h, "Publish");
    assert_eq!(shown(&h), "This layer was last published to its dataset from /elsewhere/other.rgis, so nothing was sent.");
    assert!(h.query_by_label("Update It…").is_some());
    click(&mut h, "Analyze");
    let said = shown(&h);
    assert_words(&said);
    assert!(said.contains("Publish asks before it updates that dataset from this project, and Publish as New makes another one"), "{said}");

    // Its item is for a layer of another name, or for a map that is gone.
    let source = |h: &mut Harness<'static, RustGisApp>, name: &str, map: &str| {
        let i = &mut h.state_mut().session.project.shared[0];
        i.source = name.into();
        i.remote.as_mut().unwrap().map = map.into();
        h.run_steps(2);
    };
    source(&mut h, "Towns", "Gone");
    click(&mut h, "Analyze");
    let said = shown(&h);
    assert_words(&said);
    assert!(said.contains("give this layer the item's name and choose Update Existing Dataset"), "{said}");
    h.state_mut().session.project.shared.truncate(1);
    source(&mut h, "Cities", "Gone");
    click(&mut h, "Analyze");
    let said = shown(&h);
    assert_words(&said);
    assert!(said.ends_with("choose Update Existing Dataset where the pane offers it, or Publish as New"), "{said}");
    let shared = &mut h.state_mut().session.project.shared;
    let mut twin = shared[0].clone();
    twin.id += 1;
    shared.push(twin);
    h.run_steps(2);
    click(&mut h, "Analyze");
    let said = shown(&h);
    assert_words(&said);
    assert!(said.ends_with(". Choose Publish as New to give this layer a dataset of its own"), "{said}");
}

/// The pane's own words in an engine message are in the interface's language.
#[test]
fn the_panes_words_in_a_refusal_are_translated() {
    use crate::i18n::{Lang, current, set_current};
    use rustgis_engine::plugins;
    let words = [("analyze again", "erneut analysieren"), (". Choose Publish as New to give this layer a dataset of its own", ". Als neu")];
    let pkg = plugins::Package::from_zip(&plugins::testing::translating_package("geolens-words", &words)).unwrap();
    plugins::load(pkg, "test").unwrap();
    let before = current();
    set_current(Lang::from_code("de").unwrap());
    let renamed = super::in_words("Rename one and run share.analyzeGeoLens again.");
    let several = super::in_words(
        "Two match; name the item to publish to its dataset, or publish this layer as new (\"asNew\": true), then name its item",
    );
    set_current(before);
    plugins::unload("geolens-words");
    assert_eq!((renamed.as_str(), several.as_str()), ("Rename one and erneut analysieren.", "Two match. Als neu"));
}

/// The engine's refusals that ask for Analyze name the command; in the pane they name the step.
#[test]
fn a_refusal_that_asks_for_analyze_names_no_command() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness();
    let c = ready(&mut h, &server);
    choose_connection(&mut h);
    let refused = |h: &mut Harness<'static, RustGisApp>, more: serde_json::Value, said: &str| {
        let mut p = json!({"connection": c, "layer": "Cities"});
        p.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let error = h.state_mut().session.run("share.publishGeoLens", &p).unwrap_err();
        let shown = super::in_words(&error);
        assert_words(&shown);
        assert!(error.contains("share.analyzeGeoLens") && shown.contains(said), "{shown}");
    };
    h.state_mut().session.run("project.save", &json!({"path": dir.path().join("p.rgis")})).unwrap();
    refused(&mut h, json!({}), "analyze Cities first: ");
    // Renamed while Analyze runs.
    h.state_mut().reads_off_frame = true;
    control(&h, "Analyze").click();
    h.run_steps(1);
    h.state_mut().session.run("layer.rename", &json!({"layer": "Cities", "name": "Towns"})).unwrap();
    wait_landed(&mut h, "Analyze");
    let said = shown(&h);
    assert_words(&said);
    assert!(said.ends_with("renamed or removed while Analyze ran. Analyze again."), "{said}");
    h.state_mut().session.run("layer.rename", &json!({"layer": "Towns", "name": "Cities"})).unwrap();
    h.run_steps(2);
    h.state_mut().reads_off_frame = false;
    click(&mut h, "Analyze");
    let project = &mut h.state_mut().session.project;
    let item = project.shared[0].id;
    project.shared[0].remote.as_mut().unwrap().map = String::new();
    h.state_mut().session.run("project.save", &json!({})).unwrap();
    refused(&mut h, json!({"item": item}), "To publish Cities to its dataset, analyze it first");
    let project = &mut h.state_mut().session.project;
    let twin = project.maps[0].clone();
    project.maps.push(twin);
    refused(&mut h, json!({}), "Give the maps distinct names and analyze again.");
}

/// An OGC API connection without the server's /api isn't in the list: the pane says why and opens it.
#[test]
fn a_connection_without_api_is_named_instead_of_missing() {
    let mut h = harness();
    let app = h.state_mut();
    app.run("ui.pane.geolens", json!({"open": true})).unwrap();
    let new = |app: &mut RustGisApp, name: &str, address: &str| {
        let c = app.session.run("connection.new", &json!({"kind": "ogcapi", "name": name, "address": address})).unwrap();
        c["id"].as_str().unwrap().to_string()
    };
    h.run_steps(2);
    assert!(h.query_by_label("Edit Connection…").is_none());
    let id = new(h.state_mut(), "Town GIS", "https://gis.example.org");
    h.run_steps(2);
    assert!(h.query_by_label_contains("The address of the connection Town GIS doesn't end in /api").is_some());
    click(&mut h, "Edit Connection…");
    assert_eq!(h.state().ui.connection.id.as_deref(), Some(id.as_str()));
    h.state_mut().dialogs.open = None;
    new(h.state_mut(), "Stand-in", "https://gis.example.org/api");
    h.run_steps(2);
    assert!(h.query_by_label_contains("doesn't end in /api").is_none(), "one to choose is there");
}

/// The layer list has feature layers only, and says so on a map with something else.
#[test]
fn the_layer_list_says_what_it_leaves_out() {
    let why = "Only feature layers can be published here, so rasters and tables aren't listed.";
    for (file, data) in [("staff.csv", "name\nAda\n"), ("grid.asc", "ncols 2\nnrows 2\nxllcorner 0\nyllcorner 0\ncellsize 1\n1 2\n3 4\n")] {
        let mut h = harness();
        let app = h.state_mut();
        while let Some(id) = app.session.map().layers.iter().find(|l| l.is_raster()).map(|l| l.id) {
            app.session.run("layer.remove", &json!({"layer": id})).unwrap();
        }
        app.session.project.tables.clear();
        app.run("ui.pane.geolens", json!({"open": true})).unwrap();
        h.run_steps(2);
        assert!(h.query_by_label(why).is_none());
        h.state_mut().session.run("layer.addDataText", &json!({"fileName": file, "text": data})).unwrap();
        h.run_steps(2);
        assert!(h.query_by_label(why).is_some(), "{file}");
    }
}

/// The toolkit fills the rows of a right-to-left paragraph from its end, so the pane breaks it first.
#[test]
fn a_wrapped_persian_paragraph_starts_with_its_first_words() {
    let mut h = harness();
    h.state_mut().run("ui.language", json!({"code": "fa"})).unwrap();
    h.state_mut().run("ui.pane.geolens", json!({"open": true})).unwrap();
    h.run_steps(3);
    let fa = crate::i18n::Lang::from_code("fa").unwrap();
    for key in [
        "Publish a layer to a GeoLens server, as a dataset you can share from there.",
        "No saved GeoLens connection. Add an OGC API connection to the server's /api address, with an API key in the X-Api-Key header.",
    ] {
        let whole = crate::i18n::outgoing(crate::i18n::tr(fa, key)).into_owned();
        let first = whole.split(' ').take(3).collect::<Vec<_>>().join(" ");
        let node = h.get_by_label_contains(&first);
        let shown = node.accesskit_node().value().or_else(|| node.accesskit_node().label()).unwrap_or_default().to_string();
        let rows: Vec<&str> = shown.split('\n').collect();
        assert!(rows.len() > 1 && rows[0].starts_with(&first), "{rows:?}");
        assert_eq!(rows.join(" "), whole);
    }
}

/// While the server imports there is nothing to count, so the pane names the step instead of
/// leaving the upload's bar full.
#[test]
fn the_import_is_named_while_the_server_works() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    server.state.lock().unwrap().job_reply = Some(json!({"status": "running"}));
    let dir = tempfile::tempdir().unwrap();
    let mut h = analyzed(&server, &dir.path().join("p.rgis"));
    h.state_mut().reads_off_frame = true;
    click(&mut h, "Publish");
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !server.paths().contains(&"POST /api/jobs/status/".to_string()) {
        assert!(std::time::Instant::now() < end, "the import was never asked about: {:?}", server.paths());
        std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the publish runs on the export's thread
        h.run_steps(1);
    }
    h.run_steps(2);
    assert!(h.query_by_label("GeoLens is importing it…").is_some() && h.query_by_label("Publishing…").is_none());
    assert_eq!(crate::exportjob::progress_of(h.state(), super::PUBLISH), Some((None, true)), "no bar, and Cancel");
    let step = crate::exportjob::waiting_of(h.state(), super::PUBLISH).unwrap();
    for lang in crate::i18n::Lang::all().filter(|l| l.code() != "en") {
        assert_ne!(crate::i18n::tr(lang, step), step, "{} has no translation of {step:?}", lang.code());
    }
    server.state.lock().unwrap().job_reply = None;
    wait_landed(&mut h, "Publish");
    assert!(h.query_by_label("Published").is_some());
}
