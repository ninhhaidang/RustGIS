//! Publish › Share As › To GeoLens (#3262) against a stand-in GeoLens on this computer: what each
//! command sends, what it keeps in the project, and where it stops.

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::cmd::sharing::{MAX_ITEMS, RemoteItem, SharedItem, make_room};
use crate::{Project, Session};

/// The publish tests run one at a time: each checks no temporary folder of theirs is left behind.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const KEY: &str = "glk-synthetic-publish-key";
const POINTS: &str = r#"{"type":"FeatureCollection","features":[
{"type":"Feature","properties":{"n":1,"name":"a"},"geometry":{"type":"Point","coordinates":[1,1]}},
{"type":"Feature","properties":{"n":2,"name":"b"},"geometry":{"type":"Point","coordinates":[2,2]}}]}"#;

/// A manifest to publish, not only to check.
const APPLIED: &str = "applied";

/// A request the stand-in was sent.
#[derive(Clone, Debug)]
struct Asked {
    method: String,
    path: String,
    key: Option<String>,
    body: Vec<u8>,
}

impl Asked {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

/// How the stand-in answers.
struct Behaviour {
    contract: u64,
    /// Coded warnings a manifest's dry run gives.
    warnings: Vec<&'static str>,
    /// Refuse the dataset key: with A050 (`true`), or with the message alone (`false`), as
    /// GeoLens 1.36 does.
    refuse_key: Option<bool>,
    /// Answer the job status with a server error.
    status_fails: bool,
    /// Report every import job as failed.
    job_fails: bool,
    /// Answer an applied manifest without its job's id.
    no_job_id: bool,
    /// The dataset page link an applied manifest gives.
    page: Option<String>,
    /// How many warnings a completed job lists.
    job_warnings: usize,
    /// How many errors a dry run refuses with.
    errors: usize,
    /// Answer an applied manifest with an error-severity message and a create's action.
    apply_errors: bool,
    /// How many warnings without a message or kind a completed job lists.
    untold_job_warnings: usize,
    /// Take no FlatGeobuf, only GeoPackages.
    only_gpkg: bool,
    /// Answer requests to this path (or `APPLIED`) with this status and this body.
    instead: Option<(&'static str, u16, Value)>,
}

#[derive(Default)]
struct State {
    asked: Vec<Asked>,
    /// Dataset keys published, with their ids.
    datasets: Vec<(String, String)>,
    uploads: usize,
    /// Each applied upload's job, with the dataset it writes.
    jobs: Vec<(String, String)>,
    /// The statuses the next job status answers give, before the last one.
    statuses: Vec<&'static str>,
}

/// A GeoLens of its own on 127.0.0.1, its API at `/api`.
struct GeoLens {
    api: String,
    state: Arc<Mutex<State>>,
    behaviour: Arc<Mutex<Behaviour>>,
}

impl GeoLens {
    fn new() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api = format!("http://{}/api", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State::default()));
        let behaviour = Arc::new(Mutex::new(Behaviour {
            contract: 2,
            warnings: Vec::new(),
            refuse_key: None,
            status_fails: false,
            job_fails: false,
            no_job_id: false,
            page: None,
            job_warnings: 0,
            errors: 0,
            apply_errors: false,
            untold_job_warnings: 0,
            only_gpkg: false,
            instead: None,
        }));
        let (st, be) = (state.clone(), behaviour.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let Some(asked) = read(&mut stream) else { continue };
                let (status, body) = answer(&asked, &mut st.lock().unwrap(), &be.lock().unwrap());
                st.lock().unwrap().asked.push(asked);
                let _ = stream.write_all(
                    format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                );
            }
        });
        GeoLens { api, state, behaviour }
    }

    fn asked(&self) -> Vec<Asked> {
        self.state.lock().unwrap().asked.clone()
    }

    fn forget(&self) {
        self.state.lock().unwrap().asked.clear();
    }

    fn paths(&self) -> Vec<String> {
        self.asked().iter().map(|a| format!("{} {}", a.method, a.path)).collect()
    }

    /// The manifests applied (not dry runs).
    fn applied(&self) -> Vec<Value> {
        self.asked().iter().filter(|a| a.path == "/api/ingest/manifest/apply").map(Asked::json).filter(|m| m["dry_run"] == false).collect()
    }
}

fn read(stream: &mut std::net::TcpStream) -> Option<Asked> {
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
    Some(Asked { method: first.next()?.into(), path: first.next()?.into(), key: header("x-api-key"), body })
}

fn answer(asked: &Asked, st: &mut State, be: &Behaviour) -> (u16, String) {
    if asked.key.as_deref() != Some(KEY) {
        return (401, json!({"type": "about:blank", "title": "Unauthorized", "status": 401, "detail": "Not authenticated"}).to_string());
    }
    if let Some((_, status, body)) = be.instead.as_ref().filter(|(path, ..)| {
        *path == asked.path || (*path == APPLIED && asked.path.ends_with("/manifest/apply") && asked.json()["dry_run"] == false)
    }) {
        return (*status, body.to_string());
    }
    let job = |n: usize| format!("00000000-0000-4000-8000-{n:012}");
    match (asked.method.as_str(), asked.path.as_str()) {
        ("GET", "/api/capabilities/") => {
            let caps = json!({
                "publish_contract": be.contract,
                "upload": {"max_file_size_bytes": 1 << 20, "allowed_extensions": if be.only_gpkg { vec![".gpkg"] } else { vec![".fgb", ".gpkg", ".zip"] }, "presigned": false},
                "status_order": ["draft", "ready", "internal", "published"],
                "flags": {"require_metadata_for_publish": false},
                "me": {"username": "publisher", "permissions": ["read", "upload"], "key": {"scope": "publish", "expires_at": null}},
            });
            (200, caps.to_string())
        }
        ("POST", "/api/ingest/upload") => {
            st.uploads += 1;
            (202, json!({"job_id": job(st.uploads)}).to_string())
        }
        ("POST", "/api/ingest/manifest/apply") => {
            let m = asked.json();
            let d = &m["datasets"][0];
            let key = d["key"].as_str().unwrap_or("").to_string();
            let upload = d["sources"][0]["uri"].as_str().unwrap_or("").trim_start_matches("upload:").to_string();
            let known = st.datasets.iter().find(|(k, _)| *k == key).map(|(_, id)| id.clone());
            let mut entry = json!({"dataset_key": key, "message": "", "errors": [], "messages": []});
            if let Some(coded) = be.refuse_key {
                let text = "This manifest key belongs to a dataset or apply you don't own. Use a different key, or have the dataset transferred to you first.";
                entry["action"] = json!("error");
                if coded {
                    entry["messages"] = json!([{"code": "A050", "severity": "error", "message": text}]);
                } else {
                    entry["errors"] = json!([text]);
                }
            } else if m["dry_run"] == true && be.errors > 0 {
                entry["action"] = json!("error");
                entry["errors"] = (0..be.errors).map(|n| json!(format!("refusal {n}"))).collect();
            } else if m["dry_run"] == true {
                entry["action"] = json!(if known.is_some() { "update" } else { "create" });
                entry["messages"] =
                    be.warnings.iter().map(|c| json!({"code": c, "severity": "warning", "message": "a synthetic warning"})).collect();
            } else {
                let id = known.clone().unwrap_or_else(|| format!("dataset-{}", st.datasets.len() + 1));
                if known.is_none() {
                    st.datasets.push((key, id.clone()));
                }
                entry["action"] = json!(if known.is_some() { "update" } else { "create" });
                st.jobs.push((upload.clone(), id.clone()));
                if !be.no_job_id {
                    entry["job_id"] = json!(upload);
                }
                if let Some(page) = &be.page {
                    entry["links"] = json!({"page": page});
                }
                if be.apply_errors {
                    entry["messages"] = json!([{"code": "A099", "severity": "error", "message": "a synthetic refusal at apply"}]);
                }
                // As GeoLens 1.36: a create's answer has no dataset id; its job's status does.
                if known.is_some() {
                    entry["dataset_id"] = json!(id);
                }
            }
            (200, json!({"accepted": true, "dry_run": m["dry_run"], "results": [entry]}).to_string())
        }
        ("POST", "/api/jobs/status/") if be.status_fails => (503, json!({"detail": "Service Unavailable"}).to_string()),
        ("POST", "/api/jobs/status/") => {
            let id = asked.json()["job_ids"][0].clone();
            let dataset = st.jobs.iter().find(|(j, _)| id == j.as_str()).map(|(_, d)| d.clone());
            let status = if !st.statuses.is_empty() {
                st.statuses.remove(0)
            } else if be.job_fails {
                "failed"
            } else {
                "complete"
            };
            let mut warnings: Vec<Value> = (0..be.job_warnings).map(|n| json!({"message": format!("job warning {n}")})).collect();
            warnings.extend((0..be.untold_job_warnings).map(|n| json!({"line": n})));
            (200, json!({"jobs": [{"id": id, "status": status, "dataset_id": dataset, "warnings": warnings}]}).to_string())
        }
        ("POST", p) if p.starts_with("/api/jobs/") && p.ends_with("/cancel") => (200, "{}".into()),
        _ => (404, json!({"detail": "Not Found"}).to_string()),
    }
}

/// A folder removed however the test ends.
struct Dir(std::path::PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir(name: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("rustgis-geolens-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

/// This process's publish temporary folders now in the system's temporary folder; a runner such
/// as nextest runs other tests in other processes that share it.
fn scratch_folders() -> usize {
    let ours = format!("rustgis-geolens-{}-", std::process::id());
    std::fs::read_dir(std::env::temp_dir())
        .map(|r| r.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(&ours)).count())
        .unwrap_or(0)
}

/// A session with layer `pontos` and a logged-in connection to `server`; its id.
fn session(server: &GeoLens, d: &Dir) -> (Session, Value) {
    let source = d.0.join("pontos.geojson");
    std::fs::write(&source, POINTS).unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": source})).unwrap();
    let c = s.run("connection.new", &json!({"kind": "ogcapi", "address": server.api, "auth": "header", "keyName": "X-Api-Key"})).unwrap();
    s.run("connection.login", &json!({"id": c["id"], "apiKey": KEY, "allowInsecure": true})).unwrap();
    (s, c["id"].clone())
}

fn geolens_items(s: &Session) -> Vec<SharedItem> {
    s.project.shared.iter().filter(|i| i.remote.is_some()).cloned().collect()
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_makes_a_private_dataset_and_updates_it_with_the_same_key() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let before = scratch_folders();
    let server = GeoLens::new();
    let d = dir("first");
    let (mut s, c) = session(&server, &d);
    // An edit made before the item is recorded, undone after it is published.
    s.run("layer.definitionQuery", &json!({"layer": "pontos", "where": "n > 0"})).unwrap();

    let analyzed = s.run("share.analyzeGeoLens", &json!({"layer": "pontos", "connection": c})).unwrap();
    assert_eq!(analyzed["features"], 2, "{analyzed}");
    assert_eq!(analyzed["format"], "FlatGeobuf");
    assert_eq!(server.paths(), ["GET /api/capabilities/"], "Analyze sends nothing of the layer");
    let items = geolens_items(&s);
    assert_eq!(items.len(), 1);
    let key = items[0].remote.as_ref().unwrap().dataset_key.clone();
    assert!(key.starts_with("rustgis-"), "{key}");
    assert_eq!(analyzed["datasetKey"], key.as_str());

    // An unsaved project would lose the key, so the next publish would make a second dataset.
    server.forget();
    let error = s.run("share.publishGeoLens", &json!({"layer": "pontos", "connection": c})).unwrap_err();
    assert!(error.starts_with("save the project first"), "{error}");
    assert!(server.asked().is_empty(), "{:?}", server.paths());

    let project = d.0.join("first.rgis");
    s.run("project.save", &json!({"path": project})).unwrap();
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&project).unwrap()).unwrap();
    assert!(saved["requires"].as_array().unwrap().iter().any(|r| r == "shared-item-remote"), "{}", saved["requires"]);

    let published = s.run("share.publishGeoLens", &json!({"layer": "pontos", "connection": c})).unwrap();
    assert_eq!(published["status"], "created", "{published}");
    assert_eq!(published["datasetId"], "dataset-1");
    let upload = server.asked().into_iter().find(|a| a.path == "/api/ingest/upload").unwrap();
    let body = String::from_utf8_lossy(&upload.body);
    assert!(body.contains("name=\"file\"; filename=\"pontos.fgb\""), "{body}");
    let applied = server.applied();
    assert_eq!(applied.len(), 1);
    let entry = &applied[0]["datasets"][0];
    assert_eq!(entry["key"], key.as_str());
    assert_eq!(entry["publication"], json!({"intent": "published"}));
    assert!(entry.get("visibility").is_none() && applied[0].get("visibility").is_none(), "a new dataset stays private: {entry}");
    assert_eq!(applied[0]["client"]["id"], "rustgis");
    assert!(entry["sources"][0]["checksum"].as_str().unwrap().starts_with("sha256:"));
    let dry = server.asked().iter().filter(|a| a.path == "/api/ingest/manifest/apply").count();
    assert_eq!(dry, 2, "a dry run, then the publish");
    let item = &geolens_items(&s)[0];
    let remote = item.remote.as_ref().unwrap();
    assert_eq!(remote.dataset_id.as_deref(), Some("dataset-1"));
    assert_eq!(remote.project, project.display().to_string());
    assert!(item.path.ends_with("/datasets/dataset-1"), "{}", item.path);

    // Undo takes back the definition query, not the item, its key or its dataset.
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.map().layers[0].definition_query, None);
    let kept = geolens_items(&s);
    assert_eq!(kept.len(), 1);
    assert_eq!(
        (kept[0].remote.as_ref().unwrap().dataset_key.as_str(), kept[0].remote.as_ref().unwrap().dataset_id.as_deref()),
        (key.as_str(), Some("dataset-1"))
    );

    server.forget();
    let again = s.run("share.publishGeoLens", &json!({"layer": "pontos", "connection": c})).unwrap();
    assert_eq!(again["status"], "updated", "{again}");
    assert_eq!(server.applied()[0]["datasets"][0]["key"], key.as_str(), "a republish sends the same key");
    assert_eq!(server.state.lock().unwrap().datasets.len(), 1);
    assert_eq!(geolens_items(&s).len(), 1);
    assert!(server.asked().iter().all(|a| a.key.as_deref() == Some(KEY)));

    // Deleted on the server: the next publish makes it again, and says so.
    server.state.lock().unwrap().datasets.clear();
    let again = s.run("share.publishGeoLens", &json!({"layer": "pontos", "connection": c})).unwrap();
    assert_eq!((again["status"].as_str(), again["datasetId"].as_str()), (Some("created"), Some("dataset-1")), "{again}");
    assert!(
        s.notices.iter().any(|n| n.text.contains("published to before (dataset-1) is gone")),
        "{:?}",
        s.notices.iter().map(|n| &n.text).collect::<Vec<_>>()
    );
    drop(s);
    assert_eq!(scratch_folders(), before, "the temporary file is removed");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_stops_at_a_warning_and_goes_ahead_with_it_accepted() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    server.behaviour.lock().unwrap().warnings = vec!["A053"];
    let d = dir("warning");
    let (mut s, c) = session(&server, &d);
    s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("w.rgis")})).unwrap();
    server.forget();

    let error = s.run("share.publishGeoLens", &json!({"layer": "pontos", "connection": c})).unwrap_err();
    assert!(error.starts_with("Nothing was published"), "{error}");
    assert!(error.contains("(A053)") && error.contains("\"accept\": [\"A053\"]"), "{error}");
    assert!(server.applied().is_empty());
    assert!(server.paths().iter().any(|p| p.starts_with("POST /api/jobs/") && p.ends_with("/cancel")), "the unused upload is cancelled");
    assert_eq!(geolens_items(&s)[0].remote.as_ref().unwrap().dataset_id, None);

    let error = s.run("share.publishGeoLens", &json!({"layer": "pontos", "connection": c, "accept": ["A099"]})).unwrap_err();
    assert!(error.contains("\"accept\": [\"A053\"]"), "another code doesn't accept it: {error}");
    let published = s.run("share.publishGeoLens", &json!({"layer": "pontos", "connection": c, "accept": ["A053"]})).unwrap();
    assert_eq!(published["status"], "created", "{published}");
    assert_eq!(server.applied().len(), 1);
    assert!(s.run("share.publishGeoLens", &json!({"layer": "pontos", "connection": c, "accept": "A053"})).is_err());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_refuses_too_long_a_description_or_tags_before_any_request() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("limits");
    let (mut s, c) = session(&server, &d);
    s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("l.rgis")})).unwrap();
    server.forget();
    let many: Vec<String> = (0..101).map(|n| n.to_string()).collect();
    for (name, value, limit) in
        [("description", json!("x".repeat(5001)), "5000"), ("tags", json!(["x".repeat(101)]), "100"), ("tags", json!(many), "100")]
    {
        let mut p = json!({"layer": "pontos", "connection": c});
        p[name] = value;
        let error = s.run("share.publishGeoLens", &p).unwrap_err();
        assert!(error.contains(&format!("is {limit}.")), "{error}");
    }
    assert!(server.paths().is_empty(), "{:?}", server.paths());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_offers_publish_as_new_for_a_key_someone_else_owns() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for coded in [true, false] {
        let server = GeoLens::new();
        let d = dir(if coded { "a050" } else { "message" });
        let (mut s, c) = session(&server, &d);
        s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
        s.run("project.save", &json!({"path": d.0.join("k.rgis")})).unwrap();
        server.behaviour.lock().unwrap().refuse_key = Some(coded);
        let error = s.run("share.publishGeoLens", &json!({"connection": c})).unwrap_err();
        assert!(error.contains("you don't own") && error.contains("publish as new"), "{error}");
        assert!(server.applied().is_empty());

        server.behaviour.lock().unwrap().refuse_key = None;
        let first = geolens_items(&s)[0].clone();
        let fresh = s.run("share.analyzeGeoLens", &json!({"connection": c, "asNew": true})).unwrap();
        assert_eq!(fresh["earlierItem"], first.id);
        s.run("project.save", &Value::Null).unwrap();
        let items = geolens_items(&s);
        assert_eq!(items.len(), 2);
        assert_ne!(items[1].remote.as_ref().unwrap().dataset_key, first.remote.as_ref().unwrap().dataset_key);
        // Two items now name the layer, so the publish names the new one.
        let error = s.run("share.publishGeoLens", &json!({"connection": c})).unwrap_err();
        assert!(error.contains("(1, 2)"), "{error}");
        s.run("share.publishGeoLens", &json!({"connection": c, "item": fresh["item"]})).unwrap();
        assert_eq!(
            server.applied()[0]["datasets"][0]["key"],
            items[1].remote.as_ref().unwrap().dataset_key.as_str(),
            "the newest item publishes"
        );
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_refuses_another_contract_another_project_and_a_layer_from_the_server() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("refusals");
    let (mut s, c) = session(&server, &d);
    for (contract, said) in [(1, "too old"), (3, "newer than this RustGIS")] {
        server.behaviour.lock().unwrap().contract = contract;
        server.forget();
        let error = s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap_err();
        assert!(error.contains(said), "{error}");
        assert_eq!(server.paths(), ["GET /api/capabilities/"]);
        assert!(geolens_items(&s).is_empty());
    }
    server.behaviour.lock().unwrap().contract = 2;

    // Published from one project file, then saved as another: updating that dataset is asked for.
    s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("one.rgis")})).unwrap();
    s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("two.rgis")})).unwrap();
    server.forget();
    let error = s.run("share.publishGeoLens", &json!({"connection": c})).unwrap_err();
    assert!(error.contains("one.rgis") && error.contains("\"update\": true"), "{error}");
    assert!(server.asked().is_empty());
    let analyzed = s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    assert!(analyzed["otherProject"].as_str().unwrap().ends_with("one.rgis"), "{analyzed}");
    assert_eq!(s.run("share.publishGeoLens", &json!({"connection": c, "update": true})).unwrap()["status"], "updated");

    // A definition query applies to what goes.
    s.run("layer.definitionQuery", &json!({"layer": "pontos", "where": "n = 1"})).unwrap();
    let analyzed = s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    assert_eq!((analyzed["features"].clone(), analyzed["filtered"].clone()), (json!(1), json!(1)), "{analyzed}");

    // A layer read from the server is already there: nothing is uploaded or recorded.
    let items = geolens_items(&s).len();
    let id = s.map().layers[0].id;
    s.map_mut().layers.iter_mut().find(|l| l.id == id).unwrap().dataset.source =
        Some(format!("{}/collections/abc-1/items?limit=1000", server.api));
    server.forget();
    let analyzed = s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    assert_eq!(analyzed["onServer"], true, "{analyzed}");
    assert!(analyzed["link"].as_str().unwrap().ends_with("/datasets/abc-1"));
    assert!(s.run("share.publishGeoLens", &json!({"connection": c})).unwrap_err().contains("(publish.onServer)"));
    assert_eq!(geolens_items(&s).len(), items);
    assert!(server.paths().iter().all(|p| p == "GET /api/capabilities/"), "{:?}", server.paths());

    let error = s.run("share.analyzeGeoLens", &json!({"connection": "nowhere"})).unwrap_err();
    assert!(error.contains("no saved connection"), "{error}");
}

fn item(id: u32, remote: bool) -> SharedItem {
    SharedItem {
        id,
        kind: if remote { "geolens" } else { "layerPackage" }.into(),
        name: format!("item {id}"),
        source: "pontos".into(),
        path: String::new(),
        created: f64::from(id),
        updated: f64::from(id),
        bytes: 0,
        this_session: false,
        remote: remote.then(|| RemoteItem {
            server: "https://gis.example.org/api".into(),
            connection: "c1".into(),
            dataset_key: format!("rustgis-{id}"),
            dataset_id: None,
            project: String::new(),
            map: String::new(),
            layer_id: None,
        }),
    }
}

#[test]
fn geolens_items_are_kept_when_shared_files_make_room() {
    // A new file share takes the oldest file share's place, never a GeoLens item's.
    // That is said, naming the file share taken off the list.
    let mut s = Session::new(Project::default());
    s.project.shared = (1..=MAX_ITEMS as u32).map(|i| item(i, i == 1)).collect();
    make_room(&mut s).unwrap();
    assert_eq!(s.project.shared.len(), MAX_ITEMS - 1);
    assert!(s.project.shared.iter().any(|i| i.id == 1) && !s.project.shared.iter().any(|i| i.id == 2));
    let said: Vec<&str> = s.notices.iter().map(|n| n.text.as_str()).collect();
    assert!(said.iter().any(|t| t.contains("the oldest file share, item 2 (") && t.contains("its file stays")), "{said:?}");
    s.project.shared = (1..=MAX_ITEMS as u32).map(|i| item(i, true)).collect();
    let mark = s.notices.len();
    let error = make_room(&mut s).unwrap_err();
    assert!(error.contains("all of them published to a server"), "{error}");
    assert_eq!(s.project.shared.len(), MAX_ITEMS);
    assert_eq!(s.notices.len(), mark, "nothing taken off, nothing said");

    // Opening a project over the limit does the same.
    let mut project = serde_json::to_value(Project::default()).unwrap();
    project["shared"] = serde_json::to_value((1..=MAX_ITEMS as u32 + 2).map(|i| item(i, i <= 2)).collect::<Vec<_>>()).unwrap();
    let said = |p: &mut Project| -> Vec<String> {
        p.take_read_notices(&crate::project::ALL_PARTS).iter().map(|n| n.english()).filter(|n| n.contains("shared item")).collect()
    };
    let mut opened = Project::from_json(&project.to_string()).unwrap();
    assert!(said(&mut opened).iter().any(|n| n.contains(": 2 shared item(s) beyond")), "{:?}", said(&mut opened));
    let shared = opened.shared;
    assert_eq!(shared.len(), MAX_ITEMS);
    assert!([1, 2].iter().all(|id| shared.iter().any(|i| i.id == *id)), "the GeoLens items stay");
    assert!(![3, 4].iter().any(|id| shared.iter().any(|i| i.id == *id)), "the oldest file shares go");

    // A file listing more GeoLens items than the limit keeps every one: each holds a key.
    project["shared"] = serde_json::to_value((1..=MAX_ITEMS as u32 + 2).map(|i| item(i, true)).collect::<Vec<_>>()).unwrap();
    let mut opened = Project::from_json(&project.to_string()).unwrap();
    assert_eq!(said(&mut opened), Vec::<String>::new(), "none is said to be removed");
    assert_eq!(opened.shared.len(), MAX_ITEMS + 2);
    s.project.shared = opened.shared;
    assert!(make_room(&mut s).unwrap_err().contains("share.removeItem"));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_items_stay_with_their_project_when_undo_crosses_another() {
    // A script's step opens another project; Undo goes back to the first, Redo to the other.
    let mut s = Session::new(Project::default());
    s.project.shared.push(item(1, true));
    s.run("script.run", &json!({"script": "project.new {\"name\":\"Other\"}"})).unwrap();
    assert!(geolens_items(&s).is_empty());
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(geolens_items(&s), vec![item(1, true)], "the first project keeps its item");
    s.run("edit.redo", &Value::Null).unwrap();
    assert!(geolens_items(&s).is_empty(), "the other project doesn't take it");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_item_removed_leaves_the_dataset_and_comes_back_with_undo() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("remove");
    let (mut s, c) = session(&server, &d);
    s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("x.rgis")})).unwrap();
    s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
    let kept = geolens_items(&s);
    server.forget();

    assert!(s.run("share.removeItem", &json!({"item": 99})).unwrap_err().contains("no shared item 99"));
    let removed = s.run("share.removeItem", &json!({"item": kept[0].id})).unwrap();
    assert_eq!((removed["removed"].as_u64(), removed["kind"].as_str()), (Some(u64::from(kept[0].id)), Some("geolens")));
    assert!(geolens_items(&s).is_empty());
    assert!(server.asked().is_empty(), "the dataset on the server is left as it is");

    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(geolens_items(&s), kept, "Undo brings the item back");
    s.run("edit.redo", &Value::Null).unwrap();
    assert!(geolens_items(&s).is_empty(), "Redo takes it out again");

    // With the item gone, the layer's next publish makes a new dataset.
    s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &Value::Null).unwrap();
    let again = s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
    assert_eq!((again["status"].as_str(), again["datasetId"].as_str()), (Some("created"), Some("dataset-2")), "{again}");

    // The new item has an id of its own, so Undo of the removal brings the first back beside it.
    let new = geolens_items(&s);
    assert_ne!(new[0].id, kept[0].id);
    s.run("edit.undo", &Value::Null).unwrap();
    let both: Vec<String> = geolens_items(&s).iter().map(|i| i.remote.as_ref().unwrap().dataset_key.clone()).collect();
    assert_eq!(both, [&kept[0], &new[0]].map(|i| i.remote.as_ref().unwrap().dataset_key.clone()));

    // A plugin without the edit permission can't take an item out.
    super::plugin("eng-geolens-view", &[]);
    let error = super::forward(&mut s, "eng-geolens-view", "share.removeItem", json!({"item": kept[0].id})).unwrap_err();
    assert!(error.contains("'edit' permission"), "{error}");
    assert_eq!(geolens_items(&s).len(), 2);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_cancelled_at_any_check_publishes_nothing_or_lands() {
    use crate::analysis::control::Control;
    use crate::cmd::exports::{export_land, export_start};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let before = scratch_folders();
    let server = GeoLens::new();
    let d = dir("cancel");
    for command in ["share.analyzeGeoLens", "share.publishGeoLens"] {
        for n in 1..=256 {
            let (mut s, c) = session(&server, &d);
            s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
            s.run("project.save", &json!({"path": d.0.join("c.rgis")})).unwrap();
            let project = serde_json::to_value(&s.project).unwrap();
            server.forget();
            let p = json!({"connection": c});
            let control = Control::cancelled_at_look(n);
            let run = export_start(&mut s, command, &p).unwrap();
            let started = run.started();
            let done = run.run(&control);
            let result = export_land(&mut s, started, done);
            let what = format!("{command}, check {n}");
            match result {
                Err(e) => {
                    assert!(e.contains("cancelled"), "{what}: {e}");
                    assert!(server.applied().is_empty(), "{what}: published after Cancel");
                    assert_eq!(serde_json::to_value(&s.project).unwrap(), project, "{what}: project changed after Cancel");
                }
                Ok(answer) if command == "share.publishGeoLens" => {
                    assert_eq!(server.applied().len(), 1, "{what}: {answer}");
                    assert_eq!(geolens_items(&s)[0].remote.as_ref().unwrap().dataset_id.as_deref(), answer["datasetId"].as_str(), "{what}");
                }
                Ok(_) => {}
            }
            assert_eq!(scratch_folders(), before, "{what}: a temporary file is left");
            if !control.is_cancelled() {
                assert!(n > 3, "{what}: looked at Cancel {} time(s) only", control.looked());
                break;
            }
            assert!(n < 256, "{what}: still cancelled at the last check");
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_recovers_a_damaged_key_as_new() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("damaged");
    let (mut s, c) = session(&server, &d);
    s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("d.rgis")})).unwrap();
    s.project.shared[0].remote.as_mut().unwrap().dataset_key = "Not a Key!".into();
    server.forget();
    let error = s.run("share.publishGeoLens", &json!({"connection": c})).unwrap_err();
    assert!(error.contains("can't be sent") && error.contains("\"asNew\": true, then share.publishGeoLens with the \"item\""), "{error}");
    assert!(server.asked().is_empty());
    let error = s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap_err();
    assert!(error.contains("can't be sent"), "Analyze says so too: {error}");

    // What the refusal says to do works.
    let fresh = s.run("share.analyzeGeoLens", &json!({"connection": c, "asNew": true})).unwrap();
    assert_eq!(fresh["earlierItem"], 1);
    s.run("project.save", &Value::Null).unwrap();
    let published = s.run("share.publishGeoLens", &json!({"connection": c, "item": fresh["item"]})).unwrap();
    assert_eq!(published["status"], "created", "{published}");
    assert_eq!(server.applied()[0]["datasets"][0]["key"], fresh["datasetKey"]);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_tells_same_named_layers_apart_by_their_items() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("same-name");
    let (mut s, c) = session(&server, &d);
    let first = s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("n.rgis")})).unwrap();
    s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap();

    // The same layer in a second map.
    s.run("map.new", &json!({"name": "Other"})).unwrap();
    let added = s.run("layer.addData", &json!({"path": d.0.join("pontos.geojson")})).unwrap();
    let other = added["layer"].clone();
    assert_eq!(s.map().layer(u32::try_from(other.as_u64().unwrap()).unwrap()).unwrap().name, "pontos");
    server.forget();
    for command in ["share.analyzeGeoLens", "share.publishGeoLens"] {
        let error = s.run(command, &json!({"connection": c, "layer": other})).unwrap_err();
        assert!(error.contains("which dataset pontos goes to is unclear") && error.contains("\"item\": 1"), "{command}: {error}");
    }
    assert!(server.asked().is_empty(), "nothing is sent for an unclear item");

    let second = s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": other, "asNew": true})).unwrap();
    s.run("project.save", &Value::Null).unwrap();
    assert_ne!(second["datasetKey"], first["datasetKey"]);
    let published = s.run("share.publishGeoLens", &json!({"connection": c, "layer": other, "item": second["item"]})).unwrap();
    assert_eq!((published["status"].as_str(), published["datasetId"].as_str()), (Some("created"), Some("dataset-2")), "{published}");
    s.run("map.activate", &json!({"name": "Map"})).unwrap();
    let again = s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos", "item": first["item"]})).unwrap();
    assert_eq!((again["status"].as_str(), again["datasetId"].as_str()), (Some("updated"), Some("dataset-1")), "{again}");
    assert_eq!(server.state.lock().unwrap().datasets.len(), 2);

    // With the copy removed, its item still names the layer: the first layer doesn't take it.
    s.run("map.activate", &json!({"name": "Other"})).unwrap();
    s.run("layer.remove", &json!({"layer": other})).unwrap();
    s.run("map.activate", &json!({"name": "Map"})).unwrap();
    assert_eq!(s.project.maps.iter().flat_map(|m| &m.layers).filter(|l| l.name == "pontos").count(), 1);
    server.forget();
    let error = s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap_err();
    assert!(error.contains("shared items for that name on this server (1, 2)"), "{error}");
    assert!(server.asked().is_empty());
    let again = s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos", "item": first["item"]})).unwrap();
    assert_eq!(again["datasetId"], "dataset-1", "{again}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_refuses_an_opened_copy_with_the_same_map_name_and_layer_id() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("same-map-name");
    let (mut s, c) = session(&server, &d);
    let path = d.0.join("maps.rgis");
    let id = s.map().layer_by_name("pontos").unwrap().id;
    let params = json!({"connection": c, "layer": id});
    let first = s.run("share.analyzeGeoLens", &params).unwrap();
    s.run("project.save", &json!({"path": path})).unwrap();
    let named = json!({"connection": c, "layer": id, "item": first["item"]});
    s.run("share.publishGeoLens", &named).unwrap();
    s.run("map.duplicate", &json!({"name": "Copy"})).unwrap();
    s.run("layer.definitionQuery", &json!({"layer": id, "where": "n = 2"})).unwrap();
    s.run("project.save", &Value::Null).unwrap();

    // Duplicate Map picks distinct names, but an existing project can supply both under one name.
    let mut file: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    file["maps"][1]["name"] = file["maps"][0]["name"].clone();
    std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
    s.run("project.open", &json!({"path": path})).unwrap();
    assert_eq!(s.map().name, s.project.maps[0].name);
    assert_eq!(s.project.maps[0].layer(id).unwrap().definition_query, None);
    assert_eq!(s.map().layer(id).unwrap().definition_query.as_deref(), Some("n = 2"));

    // The pane supplies the item id automatically when its saved map and layer id match.
    server.forget();
    let kept = geolens_items(&s);
    for command in ["share.publishGeoLens", "share.analyzeGeoLens"] {
        for p in [&named, &params] {
            let error = s.run(command, p).unwrap_err();
            assert!(error.contains("distinct names"), "{command}: {error}");
        }
    }
    assert!(server.asked().is_empty());
    assert_eq!(geolens_items(&s), kept);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_refuses_a_layer_id_reused_in_an_empty_map_with_the_same_name() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("reused-map-layer");
    let (mut s, c) = session(&server, &d);
    let name = s.map().name.clone();
    let original = s.map().instance_id();
    let id = s.map().layer_by_name("pontos").unwrap().id;
    let params = json!({"connection": c, "layer": id});
    let first = s.run("share.analyzeGeoLens", &params).unwrap();
    let named = json!({"connection": c, "layer": id, "item": first["item"]});
    s.run("project.save", &json!({"path": d.0.join("maps.rgis")})).unwrap();
    s.run("share.publishGeoLens", &named).unwrap();
    let kept = geolens_items(&s);
    server.forget();

    s.project.maps.insert(0, rustgis_map::Map::new(name.clone()));
    s.project.active_map += 1;
    assert_eq!(s.map().instance_id(), original);
    let error = s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": id, "asNew": true})).unwrap_err();
    assert!(error.contains("distinct names"), "{error}");
    assert!(server.asked().is_empty());
    assert_eq!(geolens_items(&s), kept);

    // The two maps never contain this id at the same time.
    s.run("layer.remove", &json!({"layer": id})).unwrap();
    assert!(s.map().layer(id).is_none());
    s.run("map.activate", &json!({"name": name})).unwrap();
    assert_ne!(s.map().instance_id(), original);
    let added = s.run("layer.addData", &json!({"path": d.0.join("pontos.geojson")})).unwrap();
    assert_eq!(added["layer"], id);
    s.run("layer.definitionQuery", &json!({"layer": id, "where": "n = 2"})).unwrap();
    for p in [&named, &params] {
        let error = s.run("share.publishGeoLens", p).unwrap_err();
        assert!(error.contains("distinct names"), "{error}");
    }
    assert!(server.asked().is_empty());
    assert_eq!(geolens_items(&s), kept);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_analyze_refuses_an_owner_hidden_behind_an_empty_map_of_the_same_name() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("owner-after-empty-map");
    let (mut s, c) = session(&server, &d);
    let first = s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    let named = json!({"connection": c, "layer": "pontos", "item": first["item"]});
    let empty = rustgis_map::Map::new(s.map().name.clone());
    s.project.maps.insert(0, empty);
    s.project.active_map += 1;
    s.run("map.duplicate", &json!({"name": "Copy"})).unwrap();
    server.forget();
    let error = s.run("share.analyzeGeoLens", &named).unwrap_err();
    assert!(error.contains("distinct names"), "{error}");
    assert!(server.asked().is_empty());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_requires_analyze_after_a_copy_takes_the_old_map_name() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("renamed-map");
    let (mut s, c) = session(&server, &d);
    let first = s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("map.rgis")})).unwrap();
    s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
    let params = json!({"connection": c, "layer": "pontos"});
    s.run("map.rename", &json!({"name": "Original"})).unwrap();
    assert!(s.run("share.publishGeoLens", &params).unwrap_err().contains("recorded for another layer"));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.run("share.publishGeoLens", &params).unwrap()["status"], "updated");
    s.run("edit.redo", &Value::Null).unwrap();
    s.run("map.duplicate", &json!({"name": "Map"})).unwrap();
    let named = json!({"connection": c, "layer": "pontos", "item": first["item"]});
    server.forget();
    assert!(s.run("share.publishGeoLens", &named).unwrap_err().contains("share.analyzeGeoLens"));
    s.run("map.remove", &json!({"name": "Original"})).unwrap();
    for command in ["share.analyzeGeoLens", "share.publishGeoLens"] {
        let error = s.run(command, &params).unwrap_err();
        assert!(error.contains("recorded for another layer"), "{command}: {error}");
    }
    assert!(server.asked().is_empty());
    s.run("edit.undo", &Value::Null).unwrap();
    // The copy's layer has the same name and id, so neither takes the item until one is renamed.
    for map in ["Original", "Map"] {
        s.run("map.activate", &json!({"name": map})).unwrap();
        assert!(s.run("share.analyzeGeoLens", &named).unwrap_err().contains("matches two layers named pontos"), "{map}");
    }
    s.run("layer.rename", &json!({"layer": "pontos", "name": "copied"})).unwrap();
    s.run("map.activate", &json!({"name": "Original"})).unwrap();
    assert_eq!(s.run("share.analyzeGeoLens", &named).unwrap()["datasetKey"], first["datasetKey"]);
    s.run("map.activate", &json!({"name": "Map"})).unwrap();
    s.run("layer.rename", &json!({"layer": "copied", "name": "pontos"})).unwrap();
    server.forget();
    for command in ["share.analyzeGeoLens", "share.publishGeoLens"] {
        let error = s.run(command, &named).unwrap_err();
        assert!(error.contains("a layer still in the project"), "{command}: {error}");
    }
    assert!(server.asked().is_empty());
    s.run("map.activate", &json!({"name": "Original"})).unwrap();
    let again = s.run("share.publishGeoLens", &named).unwrap();
    assert_eq!(again["datasetId"], "dataset-1");
    assert_eq!(server.applied()[0]["datasets"][0]["key"], first["datasetKey"]);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_keeps_a_newer_item_across_map_rename_undo_redo_and_rollback() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-history");
    let (mut s, c) = session(&server, &d);
    s.run("map.rename", &json!({"name": "Original"})).unwrap();
    let params = json!({"connection": c, "layer": "pontos"});
    let first = s.run("share.analyzeGeoLens", &params).unwrap();
    s.run("project.save", &json!({"path": d.0.join("history.rgis")})).unwrap();
    s.run("share.publishGeoLens", &params).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    let remote = geolens_items(&s)[0].remote.clone().unwrap();
    assert_eq!(remote.dataset_id.as_deref(), Some("dataset-1"));
    assert_eq!(first["datasetKey"], remote.dataset_key);
    assert!(s.run("share.publishGeoLens", &params).unwrap_err().contains("recorded for another layer"));
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(s.run("share.publishGeoLens", &params).unwrap()["status"], "updated");
    let failed = s.guarded("Task", true, |s| {
        s.run("map.rename", &json!({"name": "Temporary"}))?;
        Err("a later step failed".into())
    });
    assert_eq!(failed.unwrap_err(), "a later step failed");
    assert_eq!(s.map().name, "Original");
    assert_eq!(s.run("share.publishGeoLens", &params).unwrap()["status"], "updated");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_requires_an_explicit_item_after_a_removed_maps_name_is_reused() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("removed-map");
    let (mut s, c) = session(&server, &d);
    let params = json!({"connection": c, "layer": "pontos"});
    let first = s.run("share.analyzeGeoLens", &params).unwrap();
    let project = d.0.join("removed.rgis");
    s.run("project.save", &json!({"path": project})).unwrap();
    s.run("share.publishGeoLens", &params).unwrap();
    s.run("map.duplicate", &json!({"name": "Copy"})).unwrap();
    server.forget();
    s.run("map.remove", &json!({"name": "Map"})).unwrap();
    s.run("map.rename", &json!({"name": "Map"})).unwrap();
    assert!(s.run("share.publishGeoLens", &params).unwrap_err().contains("recorded for another layer"));
    s.run("edit.undo", &Value::Null).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    let named = json!({"connection": c, "layer": "pontos", "item": first["item"]});
    assert!(s.run("share.publishGeoLens", &named).unwrap_err().contains("a layer still in the project"));
    s.run("edit.redo", &Value::Null).unwrap();
    s.run("edit.redo", &Value::Null).unwrap();
    s.run("project.save", &Value::Null).unwrap();
    s.run("project.open", &json!({"path": project})).unwrap();
    for command in ["share.analyzeGeoLens", "share.publishGeoLens"] {
        let error = s.run(command, &params).unwrap_err();
        assert!(error.contains("recorded for another layer"), "{command}: {error}");
    }
    assert!(server.asked().is_empty());
    let recovered = s.run("share.analyzeGeoLens", &named).unwrap();
    assert_eq!(recovered["datasetKey"], first["datasetKey"]);
    assert_eq!(s.run("share.publishGeoLens", &params).unwrap()["datasetId"], "dataset-1");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_offline_removal_requires_analyze_after_deletion_or_rename() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("offline-map");
    let (mut s, c) = session(&server, &d);
    let area = json!({"name": "Field"});
    s.run("offline.download", &json!({"name": "Field", "extent": [0, 0, 3, 3]})).unwrap();
    s.run("offline.open", &area).unwrap();
    let offline = s.map().name.clone();
    let params = json!({"connection": c, "layer": "pontos"});
    let first = s.run("share.analyzeGeoLens", &params).unwrap();
    server.forget();
    s.run("offline.remove", &area).unwrap();
    s.run("map.rename", &json!({"name": offline})).unwrap();
    let error = s.run("share.analyzeGeoLens", &params).unwrap_err();
    assert!(error.contains("recorded for another layer"), "{error}");
    assert!(server.asked().is_empty());

    // If the original has gone, removing the area keeps the offline map under a new name.
    s.run("edit.undo", &Value::Null).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    s.run("map.remove", &json!({"name": "Map"})).unwrap();
    s.run("offline.remove", &area).unwrap();
    assert_eq!(s.map().name, "Field (kept)");
    assert!(s.run("share.analyzeGeoLens", &params).unwrap_err().contains("recorded for another layer"));
    let named = json!({"connection": c, "layer": "pontos", "item": first["item"]});
    assert_eq!(s.run("share.analyzeGeoLens", &named).unwrap()["datasetKey"], first["datasetKey"]);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_finds_a_renamed_layers_item_when_named() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("renamed");
    let (mut s, c) = session(&server, &d);
    let first = s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("r.rgis")})).unwrap();
    s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
    s.run("layer.rename", &json!({"layer": "pontos", "name": "points"})).unwrap();

    let mark = s.notices.len();
    let analyzed = s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "points", "item": first["item"]})).unwrap();
    assert_eq!(analyzed["datasetKey"], first["datasetKey"]);
    assert!(s.notices[mark..].iter().all(|n| !n.text.contains("no shared item")));
    // The item now goes by the new name, so the next publish finds it unasked.
    let again = s.run("share.publishGeoLens", &json!({"connection": c, "layer": "points"})).unwrap();
    assert_eq!(again["datasetId"], "dataset-1", "{again}");

    // Renamed again and analysed without the item: Analyze says which item it may be.
    s.run("layer.rename", &json!({"layer": "points", "name": "spots"})).unwrap();
    let mark = s.notices.len();
    s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "spots"})).unwrap();
    let said: Vec<&str> = s.notices[mark..].iter().map(|n| n.text.as_str()).collect();
    assert!(said.iter().any(|t| t.contains("spots has no shared item on this server") && t.contains("1 (points)")), "{said:?}");
    // Doing as the note says leaves one item for the name, not the one that Analyze made too.
    s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "spots", "item": first["item"]})).unwrap();
    assert_eq!(geolens_items(&s).len(), 1);
    let again = s.run("share.publishGeoLens", &json!({"connection": c, "layer": "spots"})).unwrap();
    assert_eq!(again["datasetId"], "dataset-1", "{again}");
}

/// A rename leaves the item its old name until Analyze names the item for the layer again. When
/// both happen while a publish runs, its end keeps the new name.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_keeps_the_name_analyze_gave_its_item_meanwhile() {
    use crate::analysis::control::Control;
    use crate::cmd::exports::{export_land, export_start};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("renamed-meanwhile");
    let (mut s, c) = session(&server, &d);
    let first = s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("m.rgis")})).unwrap();
    let names = |s: &Session| -> Vec<(String, String)> { geolens_items(s).into_iter().map(|i| (i.source, i.name)).collect() };
    let run = export_start(&mut s, "share.publishGeoLens", &json!({"connection": c})).unwrap();
    let started = run.started();
    let done = run.run(&Control::new());
    s.run("layer.rename", &json!({"layer": "pontos", "name": "points"})).unwrap();
    assert_eq!(names(&s), [("pontos".to_string(), "pontos".to_string())]);
    s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "points", "item": first["item"]})).unwrap();
    export_land(&mut s, started, done).unwrap();
    assert_eq!(names(&s), [("points".to_string(), "points".to_string())]);
    let again = s.run("share.publishGeoLens", &json!({"connection": c, "layer": "points"})).unwrap();
    assert_eq!((again["status"].as_str(), again["datasetId"].as_str()), (Some("updated"), Some("dataset-1")), "{again}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_keeps_the_dataset_when_its_job_cant_be_followed() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("unfollowed");
    let (mut s, c) = session(&server, &d);
    s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("f.rgis")})).unwrap();
    server.behaviour.lock().unwrap().status_fails = true;
    let published = s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
    // A create's answer names no dataset, so until its job is read the item has none.
    assert_eq!((published["status"].as_str(), published["datasetId"].as_str()), (Some("pending"), None), "{published}");
    assert!(s.notices.iter().any(|n| n.text.contains("the publish was sent, but how its import is going couldn't be read")));
    server.behaviour.lock().unwrap().status_fails = false;
    let again = s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
    assert_eq!((again["status"].as_str(), again["datasetId"].as_str()), (Some("updated"), Some("dataset-1")), "{again}");
    assert_eq!(geolens_items(&s)[0].remote.as_ref().unwrap().dataset_id.as_deref(), Some("dataset-1"));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_keeps_a_pending_create_when_a_renamed_layer_names_its_old_item() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("pending-rename");
    let (mut s, c) = session(&server, &d);
    let first = s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("q.rgis")})).unwrap();
    s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();

    // Renamed, then published as a new dataset whose job can't be followed: its create is on
    // the server, and the item has no dataset id.
    s.run("layer.rename", &json!({"layer": "pontos", "name": "points"})).unwrap();
    let second = s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "points"})).unwrap();
    s.run("project.save", &Value::Null).unwrap();
    server.behaviour.lock().unwrap().status_fails = true;
    let pending = s.run("share.publishGeoLens", &json!({"connection": c, "layer": "points"})).unwrap();
    assert_eq!((pending["status"].as_str(), pending["datasetId"].as_str()), (Some("pending"), None), "{pending}");
    server.behaviour.lock().unwrap().status_fails = false;

    s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "points", "item": first["item"]})).unwrap();
    let keys: Vec<String> = geolens_items(&s).iter().map(|i| i.remote.as_ref().unwrap().dataset_key.clone()).collect();
    assert!(keys.iter().any(|k| second["datasetKey"] == k.as_str()), "the pending create's item stays: {keys:?}");
    assert_eq!(keys.len(), 2);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_keeps_a_failed_creates_item_when_a_renamed_layer_names_its_old_item() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("failed-rename");
    let (mut s, c) = session(&server, &d);
    let first = s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("j.rgis")})).unwrap();
    s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();

    // Renamed and published as a new dataset whose import fails: GeoLens can retry that job,
    // which makes a dataset with the key.
    s.run("layer.rename", &json!({"layer": "pontos", "name": "points"})).unwrap();
    let second = s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "points"})).unwrap();
    s.run("project.save", &Value::Null).unwrap();
    server.behaviour.lock().unwrap().job_fails = true;
    let error = s.run("share.publishGeoLens", &json!({"connection": c, "layer": "points"})).unwrap_err();
    assert!(error.contains("the server's import job ended failed"), "{error}");
    server.behaviour.lock().unwrap().job_fails = false;

    s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "points", "item": first["item"]})).unwrap();
    let keys: Vec<String> = geolens_items(&s).iter().map(|i| i.remote.as_ref().unwrap().dataset_key.clone()).collect();
    assert!(keys.iter().any(|k| second["datasetKey"] == k.as_str()), "the failed create's item stays: {keys:?}");
    assert_eq!(keys.len(), 2);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_item_saves_the_server_address_without_credentials() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("address");
    let (mut s, _) = session(&server, &d);
    // Credentials written into the address: the connection keeps it without them.
    let given = server.api.replacen("http://", "http://someone:pa55word@", 1) + "?apikey=s3cr3t-in-the-address";
    let c = s.run("connection.new", &json!({"kind": "ogcapi", "address": given, "auth": "header", "keyName": "X-Api-Key"})).unwrap();
    s.run("connection.login", &json!({"id": c["id"], "apiKey": KEY, "allowInsecure": true})).unwrap();
    s.run("share.analyzeGeoLens", &json!({"connection": c["id"]})).unwrap();
    let path = d.0.join("a.rgis");
    s.run("project.save", &json!({"path": path})).unwrap();
    let saved = std::fs::read_to_string(&path).unwrap();
    for secret in ["someone", "pa55word", "s3cr3t"] {
        assert!(!saved.contains(secret), "{secret} is in the project file");
    }
    let server_saved = geolens_items(&s)[0].remote.as_ref().unwrap().server.clone();
    assert!(server_saved.starts_with("http://127.0.0.1:") && server_saved.ends_with("/api"), "{server_saved}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_refuses_as_new_and_another_layers_item() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("another-item");
    let (mut s, c) = session(&server, &d);
    let first = s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("o.rgis")})).unwrap();
    s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
    let added = s.run("layer.addData", &json!({"path": d.0.join("pontos.geojson")})).unwrap();
    s.run("layer.rename", &json!({"layer": added["layer"], "name": "outros"})).unwrap();
    server.forget();

    let error = s.run("share.publishGeoLens", &json!({"connection": c, "asNew": true})).unwrap_err();
    assert!(error.contains("asNew is share.analyzeGeoLens's"), "{error}");
    // pontos's item, pontos still in the project: neither command takes it for outros.
    for command in ["share.analyzeGeoLens", "share.publishGeoLens"] {
        let error = s.run(command, &json!({"connection": c, "layer": "outros", "item": first["item"]})).unwrap_err();
        assert!(error.contains("shared item 1 is pontos's, a layer still in the project"), "{command}: {error}");
    }
    assert_eq!(geolens_items(&s)[0].source, "pontos");
    // An item recorded without its layer's id is still pontos's by its name.
    let remote = s.project.shared[0].remote.as_mut().unwrap();
    let recorded = remote.layer_id.take();
    let error = s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "outros", "item": first["item"]})).unwrap_err();
    assert!(error.contains("shared item 1 is pontos's, a layer still in the project"), "{error}");
    s.project.shared[0].remote.as_mut().unwrap().layer_id = recorded;
    // Renamed, pontos keeps its item; Publish under the new name goes through Analyze first.
    s.run("layer.rename", &json!({"layer": "pontos", "name": "pontos 2020"})).unwrap();
    let error = s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "outros", "item": first["item"]})).unwrap_err();
    assert!(error.contains("shared item 1 is pontos 2020's"), "{error}");
    let error = s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos 2020", "item": first["item"]})).unwrap_err();
    assert!(error.contains("shared item 1 is pontos's") && error.contains("share.analyzeGeoLens for pontos 2020"), "{error}");
    assert!(server.asked().is_empty(), "nothing is sent");
}

/// A layer whose map was renamed, or that lives on in a copy of a removed map, still has its dataset:
/// another layer can't take the item, however it is named.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_refuses_another_layers_item_after_its_map_is_renamed_or_removed() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for removed in [false, true] {
        let server = GeoLens::new();
        let d = dir("detached-item");
        let (mut s, c) = session(&server, &d);
        let owner = s.map().layer_by_name("pontos").unwrap().id;
        let first = s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
        s.run("project.save", &json!({"path": d.0.join("d.rgis")})).unwrap();
        s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
        let added = s.run("layer.addData", &json!({"path": d.0.join("pontos.geojson")})).unwrap();
        s.run("layer.rename", &json!({"layer": added["layer"], "name": "Roads"})).unwrap();
        if removed {
            s.run("map.duplicate", &json!({"name": "Copy"})).unwrap();
            s.run("map.remove", &json!({"name": "Map"})).unwrap();
        } else {
            s.run("map.rename", &json!({"name": "Copy"})).unwrap();
        }
        // A layer of the same name in another map isn't the one published either.
        s.run("map.new", &json!({"name": "Other"})).unwrap();
        s.run("layer.addData", &json!({"path": d.0.join("pontos.geojson")})).unwrap();
        s.run("layer.rename", &json!({"layer": "pontos", "name": "first"})).unwrap();
        let namesake = s.run("layer.addData", &json!({"path": d.0.join("pontos.geojson")})).unwrap()["layer"].clone();
        assert_ne!(namesake, owner);
        server.forget();
        let detached = geolens_items(&s)[0].remote.clone().unwrap().map;
        // A project saved before this check can name a map that is gone.
        for map in [detached.as_str(), "Gone"] {
            s.project.shared[0].remote.as_mut().unwrap().map = map.to_string();
            let kept = geolens_items(&s);
            for (at, layer) in [("Copy", json!("Roads")), ("Other", namesake.clone()), ("Other", json!("first"))] {
                s.run("map.activate", &json!({"name": at})).unwrap();
                let id = s.layer_id(&json!({"layer": layer})).unwrap();
                assert_eq!(crate::cmd::geolens::reusable_item(&s, &server.api, id), None, "{at} {layer}");
                for command in ["share.analyzeGeoLens", "share.publishGeoLens"] {
                    let error = s.run(command, &json!({"connection": c, "layer": layer, "item": first["item"]})).unwrap_err();
                    let whose = if layer == namesake { "matches two layers named pontos" } else { "is pontos's" };
                    assert!(
                        error.contains(&format!("shared item 1 {whose}")) && error.contains("a layer still in the project (map Copy)"),
                        "{command} {at} {layer}: {error}"
                    );
                    assert!(error.contains("\"asNew\": true"), "{error}");
                }
            }
            assert_eq!(geolens_items(&s), kept);
        }
        assert!(server.asked().is_empty(), "nothing is sent");
        // The layer itself takes its item back.
        s.run("map.activate", &json!({"name": "Copy"})).unwrap();
        assert_eq!(crate::cmd::geolens::reusable_item(&s, &server.api, owner), Some(1));
        let again = s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "pontos", "item": first["item"]})).unwrap();
        assert_eq!(again["datasetKey"], first["datasetKey"]);
    }
}

/// Layer ids are per map: a layer of another file with the item's name and layer id isn't its layer.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_refuses_an_item_two_layers_of_one_name_and_id_could_have() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("same-name-and-id");
    let (mut s, c) = session(&server, &d);
    let id = s.map().layer_by_name("pontos").unwrap().id;
    let first = s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("s.rgis")})).unwrap();
    s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
    s.run("map.rename", &json!({"name": "Plan"})).unwrap();
    s.run("map.new", &json!({"name": "Other"})).unwrap();
    s.run("layer.addData", &json!({"path": d.0.join("pontos.geojson")})).unwrap();
    assert_eq!(s.map().layer_by_name("pontos").unwrap().id, id);
    server.forget();
    let named = json!({"connection": c, "layer": "pontos", "item": first["item"]});
    // As the rename leaves it, and as an older RustGIS saved it.
    for map in ["", "Map"] {
        s.project.shared[0].remote.as_mut().unwrap().map = map.to_string();
        let kept = geolens_items(&s);
        for (at, other) in [("Other", "Plan"), ("Plan", "Other")] {
            s.run("map.activate", &json!({"name": at})).unwrap();
            assert_eq!(crate::cmd::geolens::reusable_item(&s, &server.api, id), None, "{at}");
            for command in ["share.analyzeGeoLens", "share.publishGeoLens"] {
                let error = s.run(command, &named).unwrap_err();
                assert!(
                    error.contains(&format!(
                        "two layers named pontos: this one (map {at}) and a layer still in the project (map {other}). Rename or remove"
                    )),
                    "{command} {at}: {error}"
                );
            }
        }
        assert_eq!(geolens_items(&s), kept);
    }
    assert!(server.asked().is_empty(), "nothing is sent");
    s.run("map.activate", &json!({"name": "Other"})).unwrap();
    s.run("layer.rename", &json!({"layer": "pontos", "name": "others"})).unwrap();
    s.run("map.activate", &json!({"name": "Plan"})).unwrap();
    assert_eq!(crate::cmd::geolens::reusable_item(&s, &server.api, id), Some(1));
    assert_eq!(s.run("share.analyzeGeoLens", &named).unwrap()["datasetKey"], first["datasetKey"]);
}

/// FlatGeobuf has no date type: Analyze and Publish each say once which fields change, as a loss.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_names_the_date_fields_flatgeobuf_changes() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("dates");
    let (mut s, c) = session(&server, &d);
    let code = rustgis_data::loss::LossCode::ChangedDateType;
    let said = |s: &mut Session, command: &str, layer: &str| -> Vec<String> {
        let mark = s.notice_mark();
        s.run(command, &json!({"connection": c, "layer": layer})).unwrap();
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(code)).map(|n| n.text.clone()).collect()
    };
    let (analyze, publish) = ("share.analyzeGeoLens", "share.publishGeoLens");
    assert_eq!(said(&mut s, analyze, "pontos"), Vec::<String>::new());
    let dated = d.0.join("dated.geojson");
    std::fs::write(
        &dated,
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"built":"2026-03-05","seen":"2026-03-05T10:00:00","closed":"2026-04-01"},"geometry":{"type":"Point","coordinates":[1,1]}}]}"#,
    )
    .unwrap();
    s.run("layer.addData", &json!({"path": dated})).unwrap();
    // GeoJSON has no dates, so its text is made some.
    for f in &mut s.map_mut().layers.iter_mut().find(|l| l.name == "dated").unwrap().dataset.fields {
        f.ty = if f.name == "seen" { rustgis_data::FieldType::DateTime } else { rustgis_data::FieldType::Date };
    }
    let changed = ["dated: 2 date fields arrive as a date and time at midnight UTC, as FlatGeobuf has no date type: 'built', 'closed'"];
    assert_eq!(said(&mut s, analyze, "dated"), changed);
    s.run("project.save", &json!({"path": d.0.join("dates.rgis")})).unwrap();
    assert_eq!(said(&mut s, publish, "dated"), changed);
    assert_eq!(server.applied().len(), 1);
    server.behaviour.lock().unwrap().only_gpkg = true;
    assert_eq!(said(&mut s, analyze, "dated"), Vec::<String>::new(), "a GeoPackage keeps dates");
    assert_eq!(said(&mut s, publish, "dated"), Vec::<String>::new());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_follows_a_job_until_it_ends() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("statuses");
    let (mut s, c) = session(&server, &d);
    s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("j.rgis")})).unwrap();
    // A status GeoLens may add later is followed, not taken as an end.
    server.state.lock().unwrap().statuses = vec!["queued", "running"];
    let published = s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
    assert_eq!((published["status"].as_str(), published["datasetId"].as_str()), (Some("created"), Some("dataset-1")), "{published}");
    server.state.lock().unwrap().statuses = vec!["running", "cancelled"];
    let error = s.run("share.publishGeoLens", &json!({"connection": c})).unwrap_err();
    assert!(error.contains("the server's import job ended cancelled"), "{error}");
    server.state.lock().unwrap().statuses = vec!["fanned_out"];
    let split = s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
    assert_eq!(split["status"], "pending", "{split}");

    // A create or update whose answer names no job used this upload: it is followed, not cancelled.
    server.behaviour.lock().unwrap().no_job_id = true;
    server.forget();
    let again = s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
    assert_eq!((again["status"].as_str(), again["datasetId"].as_str()), (Some("updated"), Some("dataset-1")), "{again}");
    assert!(!server.paths().iter().any(|p| p.ends_with("/cancel")), "{:?}", server.paths());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_forgets_a_deleted_datasets_page_when_it_makes_it_again() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("recreated");
    let (mut s, c) = session(&server, &d);
    s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("g.rgis")})).unwrap();
    s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
    assert!(geolens_items(&s)[0].path.ends_with("/datasets/dataset-1"));
    // Deleted on the server; the create that makes it again can't be followed.
    server.state.lock().unwrap().datasets.clear();
    server.behaviour.lock().unwrap().status_fails = true;
    let pending = s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
    assert_eq!((pending["status"].as_str(), pending["datasetId"].as_str()), (Some("pending"), None), "{pending}");
    let item = &geolens_items(&s)[0];
    assert_eq!(
        (item.remote.as_ref().unwrap().dataset_id.as_deref(), item.path.as_str()),
        (None, ""),
        "the deleted dataset's id and page go"
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_says_a_warning_without_a_code_cant_be_accepted() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("uncoded");
    let (mut s, c) = session(&server, &d);
    s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("w.rgis")})).unwrap();
    for code in ["", "B001"] {
        server.behaviour.lock().unwrap().warnings = vec!["A053", code];
        let error = s.run("share.publishGeoLens", &json!({"connection": c})).unwrap_err();
        assert!(error.contains("A warning without a code such as A053 can't be accepted") && !error.contains("\"accept\": ["), "{error}");
    }
    assert!(server.applied().is_empty());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_refuses_a_layer_whose_definition_query_cant_be_read() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("query");
    let (mut s, c) = session(&server, &d);
    s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("q.rgis")})).unwrap();
    s.map_mut().layers[0].definition_query = Some("no_such_field > 1".into());
    server.forget();
    for command in ["share.analyzeGeoLens", "share.publishGeoLens"] {
        let error = s.run(command, &json!({"connection": c})).unwrap_err();
        assert!(error.contains("pontos: its definition query can't be read"), "{command}: {error}");
    }
    assert!(!server.paths().iter().any(|p| p.contains("/ingest/")), "nothing is uploaded: {:?}", server.paths());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_analyze_refuses_a_renamed_or_removed_target_at_delivery() {
    use crate::analysis::control::Control;
    use crate::cmd::exports::{export_land, export_start};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    for (change, args) in [
        ("map.rename", json!({"name": "Changed"})),
        ("map.remove", json!({"name": "Map"})),
        ("layer.rename", json!({"layer": "pontos", "name": "Changed"})),
        ("layer.remove", json!({"layer": "pontos"})),
    ] {
        let d = dir(change);
        let (mut s, c) = session(&server, &d);
        let params = json!({"connection": c, "layer": "pontos"});
        s.run("share.analyzeGeoLens", &params).unwrap();
        let run = export_start(&mut s, "share.analyzeGeoLens", &params).unwrap();
        let started = run.started();
        let done = run.run(&Control::new());
        if change == "map.remove" {
            s.run("map.duplicate", &json!({"name": "Copy"})).unwrap();
        }
        s.run(change, &args).unwrap();
        if change == "map.remove" {
            s.run("map.rename", &json!({"name": "Map"})).unwrap();
        }
        let kept = geolens_items(&s);
        let error = export_land(&mut s, started, done).unwrap_err();
        assert!(error.contains("share.analyzeGeoLens again"), "{change}: {error}");
        assert_eq!(geolens_items(&s), kept, "{change}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_analyze_cannot_take_an_item_whose_owner_undo_restored() {
    use crate::analysis::control::Control;
    use crate::cmd::exports::{export_land, export_start};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("restored-owner");
    let (mut s, c) = session(&server, &d);
    let params = json!({"connection": c, "layer": "pontos"});
    let first = s.run("share.analyzeGeoLens", &params).unwrap();
    s.run("project.save", &json!({"path": d.0.join("owner.rgis")})).unwrap();
    s.run("share.publishGeoLens", &params).unwrap();
    let published = geolens_items(&s);
    s.run("map.duplicate", &json!({"name": "Copy"})).unwrap();
    s.run("map.remove", &json!({"name": "Map"})).unwrap();
    let named = json!({"connection": c, "layer": "pontos", "item": first["item"]});
    let run = export_start(&mut s, "share.analyzeGeoLens", &named).unwrap();
    let started = run.started();
    let done = run.run(&Control::new());
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.map().name, "Copy");
    assert_eq!(geolens_items(&s), published);
    server.forget();
    let error = export_land(&mut s, started, done).unwrap_err();
    assert!(error.contains("a layer still in the project"), "{error}");
    assert_eq!(geolens_items(&s), published);
    assert!(s.run("share.publishGeoLens", &named).unwrap_err().contains("a layer still in the project"));
    assert!(server.asked().is_empty());
    s.run("map.activate", &json!({"name": "Map"})).unwrap();
    assert_eq!(s.run("share.publishGeoLens", &named).unwrap()["datasetId"], "dataset-1");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_analyze_cannot_record_a_key_if_the_target_becomes_ambiguous() {
    use crate::analysis::control::Control;
    use crate::cmd::exports::{export_land, export_start};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("ambiguous-while-analyzing");
    let (mut s, c) = session(&server, &d);
    let run = export_start(&mut s, "share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    let started = run.started();
    let done = run.run(&Control::new());
    let original = s.map().name.clone();
    s.project.maps.push(rustgis_map::Map::new(original));
    let error = export_land(&mut s, started, done).unwrap_err();
    assert!(error.contains("distinct names"), "{error}");
    assert!(geolens_items(&s).is_empty());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_analyze_records_the_original_map_after_a_switch_to_its_copy() {
    use crate::analysis::control::Control;
    use crate::cmd::exports::{export_land, export_start};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-switch");
    let (mut s, c) = session(&server, &d);
    let run = export_start(&mut s, "share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    let started = run.started();
    let done = run.run(&Control::new());
    s.run("map.duplicate", &json!({"name": "Copy"})).unwrap();
    let first = export_land(&mut s, started, done).unwrap();
    let named = json!({"connection": c, "layer": "pontos", "item": first["item"]});
    assert!(s.run("share.analyzeGeoLens", &named).unwrap_err().contains("a layer still in the project"));
    s.run("map.activate", &json!({"name": "Map"})).unwrap();
    assert_eq!(s.run("share.analyzeGeoLens", &named).unwrap()["datasetKey"], first["datasetKey"]);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_analyze_records_nothing_when_its_item_is_taken_out_meanwhile() {
    use crate::analysis::control::Control;
    use crate::cmd::exports::{export_land, export_start};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("removed-meanwhile");
    let (mut s, c) = session(&server, &d);
    let first = s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    let run = export_start(&mut s, "share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    let started = run.started();
    let done = run.run(&Control::new());
    s.run("share.removeItem", &json!({"item": first["item"]})).unwrap();
    let error = export_land(&mut s, started, done).unwrap_err();
    assert!(error.contains("its shared item 1 was taken out while Analyze ran"), "{error}");
    assert!(geolens_items(&s).is_empty(), "no new key is recorded");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_analyze_keeps_another_layers_item_when_a_renamed_layer_takes_its_name() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("rename-onto");
    let (mut s, c) = session(&server, &d);
    let first = s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("k.rgis")})).unwrap();
    s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
    // Another map's layer parcels, analysed and not yet published.
    s.run("map.new", &json!({"name": "Other"})).unwrap();
    let added = s.run("layer.addData", &json!({"path": d.0.join("pontos.geojson")})).unwrap();
    s.run("layer.rename", &json!({"layer": added["layer"], "name": "parcels"})).unwrap();
    let theirs = s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "parcels"})).unwrap();
    // The first map's layer renamed to parcels too, then given its own item.
    s.run("map.activate", &json!({"name": "Map"})).unwrap();
    s.run("layer.rename", &json!({"layer": "pontos", "name": "parcels"})).unwrap();
    s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "parcels", "item": first["item"]})).unwrap();
    let keys: Vec<String> = geolens_items(&s).iter().map(|i| i.remote.as_ref().unwrap().dataset_key.clone()).collect();
    assert_eq!(keys, [first["datasetKey"].as_str().unwrap(), theirs["datasetKey"].as_str().unwrap()], "the other layer's item stays");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_connection_address_with_a_query_is_refused() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("query-address");
    let (mut s, _) = session(&server, &d);
    let c = s
        .run(
            "connection.new",
            &json!({"kind": "ogcapi", "address": format!("{}?lang=en", server.api), "auth": "header", "keyName": "X-Api-Key"}),
        )
        .unwrap();
    s.run("connection.login", &json!({"id": c["id"], "apiKey": KEY, "allowInsecure": true})).unwrap();
    server.forget();
    let error = s.run("share.analyzeGeoLens", &json!({"connection": c["id"]})).unwrap_err();
    assert!(error.contains("isn't a GeoLens server's /api address"), "{error}");
    assert!(server.asked().is_empty());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_analyze_names_each_other_server_once() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("elsewhere");
    let (mut s, c) = session(&server, &d);
    for (id, at) in [(1, "https://a.example.org/api"), (2, "https://b.example.org/api"), (3, "https://a.example.org/api")] {
        let mut i = item(id, true);
        i.remote.as_mut().unwrap().server = at.into();
        s.project.shared.push(i);
    }
    let mark = s.notices.len();
    s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    let said = s.notices[mark..].iter().filter(|n| n.text.contains("was also published to https://a.example.org/api")).count();
    assert_eq!(said, 1);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_checks_every_warning_and_says_how_many_it_leaves_unshown() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("many-warnings");
    let (mut s, c) = session(&server, &d);
    s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("m.rgis")})).unwrap();
    let mut warnings = vec!["A053"; 100];
    warnings.push("A054");
    server.behaviour.lock().unwrap().warnings = warnings;
    let error = s.run("share.publishGeoLens", &json!({"connection": c})).unwrap_err();
    assert!(error.contains("81 more warning(s) not shown") && error.contains("\"accept\": [\"A053\", \"A054\"]"), "{error}");
    // The 101st warning, past those accepted, still stops the publish.
    let error = s.run("share.publishGeoLens", &json!({"connection": c, "accept": ["A053"]})).unwrap_err();
    assert!(error.contains("(A054)") && error.contains("\"accept\": [\"A054\"]"), "{error}");
    assert!(server.applied().is_empty());

    server.behaviour.lock().unwrap().job_warnings = 51;
    s.run("share.publishGeoLens", &json!({"connection": c, "accept": ["A053", "A054"]})).unwrap();
    let said: Vec<&str> = s.notices.iter().map(|n| n.text.as_str()).collect();
    assert!(said.iter().any(|t| t.ends_with("job warning 49")) && !said.iter().any(|t| t.ends_with("job warning 50")), "{said:?}");
    assert!(said.iter().any(|t| t.ends_with(": 1 more warning(s) not shown")), "{said:?}");

    server.behaviour.lock().unwrap().errors = 25;
    let error = s.run("share.publishGeoLens", &json!({"connection": c, "accept": ["A053", "A054"]})).unwrap_err();
    assert!(error.contains("refusal 19") && !error.contains("refusal 20") && error.contains("5 more refusal(s) not shown"), "{error}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_keeps_no_page_link_that_carries_a_login() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("page-link");
    let (mut s, c) = session(&server, &d);
    s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("p.rgis")})).unwrap();
    let origin = server.api.trim_end_matches("/api").to_string();
    let host = origin.trim_start_matches("http://");
    for (given, kept) in [
        (format!("{origin}/datasets/dataset-1?tab=map"), format!("{origin}/datasets/dataset-1?tab=map")),
        (format!("{origin}/datasets/dataset-1?token=s3cret"), format!("{origin}/datasets/dataset-1")),
        (format!("http://user:s3cret@{host}/datasets/dataset-1"), format!("{origin}/datasets/dataset-1")),
    ] {
        server.behaviour.lock().unwrap().page = Some(given.clone());
        let published = s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
        assert_eq!(published["link"], kept.as_str(), "{given}");
        assert_eq!(geolens_items(&s)[0].path, kept, "{given}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_doesnt_send_a_new_layer_to_a_renamed_layers_dataset_by_its_old_name() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("name-taken");
    let (mut s, c) = session(&server, &d);
    let first = s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("n.rgis")})).unwrap();
    s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
    // pontos renamed, and another layer given its old name.
    s.run("layer.rename", &json!({"layer": "pontos", "name": "pontos 2020"})).unwrap();
    let added = s.run("layer.addData", &json!({"path": d.0.join("pontos.geojson")})).unwrap();
    assert_eq!(s.map().layer(added["layer"].as_u64().unwrap() as u32).unwrap().name, "pontos");
    server.forget();
    for command in ["share.analyzeGeoLens", "share.publishGeoLens"] {
        let error = s.run(command, &json!({"connection": c, "layer": "pontos"})).unwrap_err();
        assert!(error.contains("shared item 1 has its name but was recorded for another layer"), "{command}: {error}");
    }
    assert!(server.applied().is_empty(), "the first dataset isn't overwritten");
    // The renamed layer takes its item back and updates its dataset.
    s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "pontos 2020", "item": first["item"]})).unwrap();
    s.run("project.save", &json!({})).unwrap();
    let again = s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos 2020"})).unwrap();
    assert_eq!((again["status"].as_str(), again["datasetId"].as_str()), (Some("updated"), Some("dataset-1")), "{again}");
    // In a renamed map, the same: asked once, then recorded for the map's new name.
    s.run("map.rename", &json!({"name": "Plan"})).unwrap();
    assert!(s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos 2020"})).is_err());
    s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "pontos 2020", "item": first["item"]})).unwrap();
    s.run("project.save", &json!({})).unwrap();
    s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos 2020"})).unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_needs_its_item_in_the_saved_file_not_every_change_saved() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("saved-key");
    let (mut s, c) = session(&server, &d);
    let project = d.0.join("k.rgis");
    // Saved before Analyze: the file has no item, so the key Analyze makes is only in memory.
    s.run("project.save", &json!({"path": project})).unwrap();
    s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    server.forget();
    let error = s.run("share.publishGeoLens", &json!({"connection": c})).unwrap_err();
    assert!(error.starts_with("save the project first"), "{error}");
    assert!(server.asked().is_empty(), "{:?}", server.paths());

    // Saved with the item: a change made after that doesn't stop the publish.
    s.run("project.save", &Value::Null).unwrap();
    s.run("project.rename", &json!({"name": "Renamed since"})).unwrap();
    assert!(s.dirty());
    let published = s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
    assert_eq!(published["status"], "created", "{published}");

    // Analyze as new makes another item, which the file doesn't have until the next save.
    let fresh = s.run("share.analyzeGeoLens", &json!({"connection": c, "asNew": true})).unwrap();
    let error = s.run("share.publishGeoLens", &json!({"connection": c, "item": fresh["item"]})).unwrap_err();
    assert!(error.starts_with("save the project first"), "{error}");
    s.run("project.save", &Value::Null).unwrap();
    s.run("share.publishGeoLens", &json!({"connection": c, "item": fresh["item"]})).unwrap();
    assert_eq!(server.state.lock().unwrap().datasets.len(), 2);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_refuses_an_apply_answered_with_an_error() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("apply-error");
    let (mut s, c) = session(&server, &d);
    s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("e.rgis")})).unwrap();
    server.behaviour.lock().unwrap().apply_errors = true;
    let error = s.run("share.publishGeoLens", &json!({"connection": c})).unwrap_err();
    assert!(error.starts_with("Nothing was published") && error.contains("a synthetic refusal at apply (A099)"), "{error}");
    assert!(server.paths().iter().any(|p| p.starts_with("POST /api/jobs/") && p.ends_with("/cancel")), "the unused upload is cancelled");
    let item = &geolens_items(&s)[0];
    assert_eq!((item.remote.as_ref().unwrap().dataset_id.as_deref(), item.path.as_str()), (None, ""), "the item isn't marked as sent");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_counts_job_warnings_without_a_message() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("untold-warnings");
    let (mut s, c) = session(&server, &d);
    s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("u.rgis")})).unwrap();
    {
        let mut be = server.behaviour.lock().unwrap();
        (be.job_warnings, be.untold_job_warnings) = (1, 2);
    }
    s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
    let said: Vec<&str> = s.notices.iter().map(|n| n.text.as_str()).collect();
    assert!(said.iter().any(|t| t.ends_with(": job warning 0")), "{said:?}");
    assert!(said.iter().any(|t| t.ends_with(": 2 more warning(s) without a message")), "{said:?}");
}

/// GeoLens shows a field's alias as the field's title. A field without one keeps the title it has
/// there, so nothing is sent for it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_publish_sends_field_aliases_and_says_how_many_it_leaves_out() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("aliases");
    let (mut s, c) = session(&server, &d);
    let project = d.0.join("aliases.rgis");
    let publish = |s: &mut Session, layer: &str| -> Vec<String> {
        let mark = s.notice_mark();
        for command in ["share.analyzeGeoLens", "share.publishGeoLens"] {
            s.run(command, &json!({"connection": c, "layer": layer})).unwrap();
            s.run("project.save", &json!({"path": project})).unwrap();
        }
        s.notices_since(mark).iter().filter(|n| n.text.contains("field alias")).map(|n| n.text.clone()).collect()
    };
    let named = |s: &mut Session, layer: &str, alias: &dyn Fn(usize) -> Option<String>| {
        let layer = s.map_mut().layers.iter_mut().find(|l| l.name == layer).unwrap();
        for (i, f) in layer.dataset.fields.iter_mut().enumerate() {
            f.alias = alias(i);
        }
    };
    named(&mut s, "pontos", &|i| (i == 0).then(|| " Number of\nsites ".into()));
    assert_eq!(publish(&mut s, "pontos"), Vec::<String>::new());
    assert_eq!(server.applied()[0]["datasets"][0]["attributes"], json!([{"source_name": "n", "title": "Number of sites"}]));
    for none in [None, Some("n".to_string()), Some("  ".into())] {
        named(&mut s, "pontos", &|i| none.clone().filter(|_| i == 0));
        server.forget();
        publish(&mut s, "pontos");
        assert!(server.applied()[0]["datasets"][0].get("attributes").is_none(), "{none:?}: {:?}", server.applied());
    }

    let wide = d.0.join("wide.geojson");
    let properties: serde_json::Map<String, Value> = (0..502).map(|n| (format!("f{n:03}"), json!(n))).collect();
    let feature = json!({"type": "Feature", "properties": properties, "geometry": {"type": "Point", "coordinates": [1, 1]}});
    std::fs::write(&wide, json!({"type": "FeatureCollection", "features": [feature]}).to_string()).unwrap();
    s.run("layer.addData", &json!({"path": wide})).unwrap();
    named(&mut s, "wide", &|i| Some(format!("Field {i}")));
    server.forget();
    let left = "wide: 2 field alias(es) aren't published, so GeoLens shows those fields' names: it takes 500 for a dataset";
    assert_eq!(publish(&mut s, "wide"), [left, left], "Analyze says it, then Publish");
    assert_eq!(server.applied()[0]["datasets"][0]["attributes"].as_array().unwrap().len(), 500);
}

/// A login GeoLens can't use is said with the way out, and another refusal by its reason; neither
/// repeats the JSON of the answer.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_says_what_is_wrong_with_the_login_instead_of_the_servers_answer() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("logins");
    let (mut s, c) = session(&server, &d);
    s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("logins.rgis")})).unwrap();
    let refused = "(publish.login) GeoLens didn't accept the connection's API key: it may be missing, mistyped, expired or revoked. Edit the connection, enter a working key and save it (connection.login).";
    let instead = |answer: Option<(&'static str, u16, Value)>| server.behaviour.lock().unwrap().instead = answer;
    let problem = |status: u16, detail: Value| json!({"type": "about:blank", "title": "Refused", "status": status, "detail": detail});
    let (caps, upload, apply) = ("/api/capabilities/", "/api/ingest/upload", "/api/ingest/manifest/apply");
    // Answered as to someone without a login.
    instead(Some((caps, 200, json!({"publish_contract": 2, "me": null}))));
    assert_eq!(s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap_err(), refused);
    for path in [caps, upload, apply, APPLIED] {
        instead(Some((path, 401, problem(401, json!("Not authenticated")))));
        assert_eq!(s.run("share.publishGeoLens", &json!({"connection": c})).unwrap_err(), refused, "{path}");
        instead(Some((path, 403, problem(403, json!("Uploads are \"closed\"\ntoday")))));
        let error = s.run("share.publishGeoLens", &json!({"connection": c})).unwrap_err();
        assert_eq!(error, "GeoLens refused the request: Uploads are \"closed\" today (http status 403)", "{path}");
    }
    // Without a reason to quote, the answer stands.
    instead(Some((caps, 422, problem(422, json!([{"msg": "too long"}])))));
    assert!(s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap_err().starts_with("http status: 422"));
    instead(None);

    s.run("connection.login", &json!({"id": c, "apiKey": "another-key", "allowInsecure": true})).unwrap();
    assert_eq!(s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap_err(), refused);
    let bare = json!({"kind": "ogcapi", "name": "Town GIS", "address": server.api, "auth": "header", "keyName": "X-Api-Key"});
    let bare = s.run("connection.new", &bare).unwrap()["id"].clone();
    server.forget();
    assert_eq!(
        s.run("share.analyzeGeoLens", &json!({"connection": bare})).unwrap_err(),
        "(publish.login) The connection Town GIS has no API key to send. Edit the connection, enter a GeoLens API key and save it (connection.login)."
    );
    assert!(server.asked().is_empty(), "nothing is asked without the key");
}
