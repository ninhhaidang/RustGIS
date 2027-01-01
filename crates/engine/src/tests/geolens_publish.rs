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
/// The id of the group "Field crew".
const FIELD_CREW: &str = "00000000-0000-4000-a000-000000000001";
const POINTS: &str = r#"{"type":"FeatureCollection","features":[
{"type":"Feature","properties":{"n":1,"name":"a"},"geometry":{"type":"Point","coordinates":[1,1]}},
{"type":"Feature","properties":{"n":2,"name":"b"},"geometry":{"type":"Point","coordinates":[2,2]}}]}"#;
const LINES: &str = r#"{"type":"FeatureCollection","features":[
{"type":"Feature","properties":{"street":"Main"},"geometry":{"type":"LineString","coordinates":[[0,0],[1,1]]}}]}"#;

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
    /// Take no format for features.
    no_vector: bool,
    /// The version the capabilities give.
    version: &'static str,
    /// The map id an applied manifest gives, in place of the map's own.
    map_id: Option<&'static str>,
    /// Whether uploads take GeoTIFF.
    tif: bool,
    /// Whether the API key may only publish (else it has full access).
    key: bool,
    /// Fail an applied manifest of `datasets`, or of `maps` alone, with this status: a server error
    /// after it is applied, as when the answer is lost, else before.
    fail: Option<(&'static str, u16)>,
    /// The title of a dataset, or the name of a map, refused when it is applied, though not in the
    /// dry run.
    refuse_title: Option<&'static str>,
    /// Whether an applied map keeps its styling, as GeoLens does for one edited there (A070).
    styling_kept: bool,
    /// Whether an upload to a dataset already there changes no data: `skip` with no job, or `update`
    /// with a finished one when its sharing changes. The same request then writes the map.
    unchanged: bool,
    /// Whether a dataset that a shared map shows is refused when it is made private (A056). With
    /// `Some(true)` a map made private by the same manifest is lowered first (A077).
    keeps_shared: Option<bool>,
    /// Refuse to lower a map first when the manifest is applied, though not in the dry run.
    lowering_fails: bool,
    /// Say of an applied manifest that it was a dry run.
    says_dry_run: bool,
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
    /// Map keys published, with their ids.
    maps: Vec<(String, String)>,
    /// Each map's and dataset's id, with its sharing level.
    visibility: Vec<(String, String)>,
    /// Each map key's layers as last applied: their keys, datasets and names.
    map_layers: Vec<(String, Vec<(String, String, String)>)>,
}

impl State {
    /// Shares the map or dataset `id` as `entry` asks, or as private when it is new and asks nothing.
    fn share(&mut self, id: &str, entry: &Value, new: bool) {
        let level = entry["visibility"].as_str().map(str::to_string).or_else(|| new.then(|| "private".to_string()));
        if let Some(level) = level {
            self.visibility.retain(|(i, _)| i != id);
            self.visibility.push((id.to_string(), level));
        }
    }

    fn level(&self, id: &str) -> Option<String> {
        self.visibility.iter().find(|(i, _)| i == id).map(|(_, level)| level.clone())
    }

    fn is_shared(&self, id: &str) -> bool {
        self.level(id).is_some_and(|level| level != "private")
    }

    /// Whether a shared map shows dataset `id`, other than one that manifest `m` makes private when
    /// the server `lowers` those first.
    fn on_a_shared_map(&self, id: &str, m: &Value, lowers: bool) -> bool {
        let lowered =
            |key: &str| lowers && m["maps"].as_array().into_iter().flatten().any(|e| e["key"] == key && e["visibility"] == "private");
        self.map_layers
            .iter()
            .filter(|(_, layers)| layers.iter().any(|(_, d, _)| d == id))
            .any(|(key, _)| !lowered(key) && self.maps.iter().any(|(k, map)| k == key && self.is_shared(map)))
    }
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
            no_vector: false,
            version: "1.36.0",
            map_id: None,
            tif: true,
            key: true,
            fail: None,
            refuse_title: None,
            styling_kept: false,
            unchanged: false,
            keeps_shared: None,
            lowering_fails: false,
            says_dry_run: false,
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
            let mut extensions = match be.only_gpkg {
                _ if be.no_vector => Vec::new(),
                true => vec![".gpkg"],
                false => vec![".fgb", ".gpkg", ".zip"],
            };
            if be.tif {
                extensions.push(".tif");
            }
            let caps = json!({
                "server": {"version": be.version, "edition": "community"},
                "basemaps": [{"id": "openfreemap-positron", "name": "OpenFreeMap Positron"}, {"id": "openstreetmap", "name": "OpenStreetMap"}],
                "publish_contract": be.contract,
                "upload": {"max_file_size_bytes": 1 << 20, "allowed_extensions": extensions, "presigned": false},
                "status_order": ["draft", "ready", "internal", "published"],
                "flags": {"require_metadata_for_publish": false},
                "me": {"username": "publisher", "permissions": ["read", "upload"], "key": {"scope": "publish", "expires_at": null},
                       "groups": [{"id": FIELD_CREW, "name": "Field crew"}, {"id": "00000000-0000-4000-a000-000000000002", "name": "Office\nannex"}]},
            });
            let mut caps = caps;
            if !be.key {
                caps["me"]["key"]["scope"] = json!("full");
            }
            (200, caps.to_string())
        }
        ("POST", "/api/ingest/upload") => {
            st.uploads += 1;
            (202, json!({"job_id": job(st.uploads)}).to_string())
        }
        ("POST", "/api/ingest/manifest/apply") => {
            let m = asked.json();
            let sent = |what: &str| if what == "maps" { m.get("datasets").is_none() } else { m.get(what).is_some() };
            let fail = be.fail.filter(|(what, _)| m["dry_run"] == false && sent(what)).map(|(_, status)| status);
            if let Some(status) = fail.filter(|s| *s < 500) {
                return (status, json!({"detail": "refused"}).to_string());
            }
            let datasets = m["datasets"].as_array().cloned().unwrap_or_default();
            let results: Vec<Value> = datasets.iter().map(|d| dataset_result(&m, d, st, be)).collect();
            let mut answer = json!({"accepted": true, "dry_run": be.says_dry_run || m["dry_run"] == true, "results": &results});
            if let Some(maps) = m["maps"].as_array() {
                let settled = |r: &Value| r["action"] == "skip" || (be.unchanged && r["action"] == "update");
                let changing: Vec<&str> = results.iter().filter(|r| !settled(r)).filter_map(|r| r["dataset_key"].as_str()).collect();
                answer["maps"] = maps.iter().map(|e| map_result(&m, e, &changing, st, be)).collect();
            }
            (fail.unwrap_or(200), answer.to_string())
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

/// The stand-in's result for one dataset entry of manifest `m`.
fn dataset_result(m: &Value, d: &Value, st: &mut State, be: &Behaviour) -> Value {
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
    } else if let (Some(lowers), Some(id)) = (be.keeps_shared, &known)
        && d["visibility"] == "private"
        && st.is_shared(id)
        && st.on_a_shared_map(id, m, lowers && (m["dry_run"] == true || !be.lowering_fails))
    {
        entry["action"] = json!("error");
        entry["messages"] = json!([{"code": "A056", "severity": "error", "message": "the dataset is used in shared maps"}]);
    } else if m["dry_run"] == true && be.errors > 0 {
        entry["action"] = json!("error");
        entry["errors"] = (0..be.errors).map(|n| json!(format!("refusal {n}"))).collect();
    } else if m["dry_run"] == true {
        entry["action"] = json!(if known.is_some() { "update" } else { "create" });
        entry["messages"] =
            be.warnings.iter().map(|c| json!({"code": c, "severity": "warning", "message": "a synthetic warning"})).collect();
    } else if be.refuse_title.is_some_and(|t| d["title"] == t) {
        entry["action"] = json!("error");
        entry["messages"] = json!([{"code": "A099", "severity": "error", "message": "a synthetic refusal at apply"}]);
    } else if let Some(id) = known.as_ref().filter(|_| be.unchanged) {
        let before = st.level(id);
        st.share(id, d, false);
        entry["dataset_id"] = json!(id);
        entry["action"] = json!("skip");
        if st.level(id) != before {
            entry["action"] = json!("update");
            entry["job_id"] = json!(upload);
            st.jobs.push((upload, id.clone()));
        }
    } else {
        let id = known.clone().unwrap_or_else(|| format!("dataset-{}", st.datasets.len() + 1));
        if known.is_none() {
            st.datasets.push((key, id.clone()));
        }
        st.share(&id, d, known.is_none());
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
    entry
}

/// The stand-in's result for one map entry of manifest `m`: as GeoLens, a map whose layers name
/// a dataset key the same request changes (`changing`), or one it doesn't hold, answers A052.
fn map_result(m: &Value, e: &Value, changing: &[&str], st: &mut State, be: &Behaviour) -> Value {
    let key = e["key"].as_str().unwrap_or("").to_string();
    let known = st.maps.iter().find(|(k, _)| *k == key).map(|(_, id)| id.clone());
    let mut entry = json!({"map_key": key, "action": if known.is_some() { "update" } else { "create" }, "messages": []});
    let missing = e["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| l["dataset_key"].as_str())
        .any(|k| changing.contains(&k) || !st.datasets.iter().any(|(d, _)| d == k));
    // As GeoLens: the keyed layers the entry no longer lists leave the map (info A059), in a dry
    // run as when it is applied.
    let listed: Vec<&str> = e["layers"].as_array().into_iter().flatten().filter_map(|l| l["key"].as_str()).collect();
    let removed: Vec<(String, String, String)> = st
        .map_layers
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, layers)| layers.iter().filter(|(k, _, _)| !listed.contains(&k.as_str())).cloned().collect())
        .unwrap_or_default();
    entry["removed_layers"] = removed.iter().map(|(k, d, _)| json!({"key": k, "dataset_id": d, "layer_id": null})).collect();
    let removed_messages: Vec<Value> = removed
        .iter()
        .map(|(k, _, name)| {
            json!({"code": "A059", "severity": "info", "layer": k, "message": format!("Layer '{name}' is no longer in the map. Its dataset stays on the server.")})
        })
        .collect();
    let narrower = narrower_datasets(m, e, known.as_deref(), st);
    if m["dry_run"] == true {
        let mut messages: Vec<Value> =
            be.warnings.iter().map(|c| json!({"code": c, "severity": "warning", "message": "a synthetic map warning"})).collect();
        // Removed layers last, so that a publish putting them first is its own doing.
        messages.extend(narrower);
        messages.extend(removed_messages);
        entry["messages"] = json!(messages);
        return entry;
    }
    if be.refuse_title.is_some_and(|t| e["name"] == t) {
        entry["action"] = json!("error");
        entry["messages"] = json!([{"code": "A099", "severity": "error", "message": "a synthetic map refusal"}]);
        return entry;
    }
    if missing {
        entry["action"] = json!("error");
        // As GeoLens: a refused map says what else it would.
        let mut messages = vec![json!({"code": "A052", "severity": "error", "message": "a layer's dataset isn't in yet"})];
        messages.extend(narrower);
        messages.extend(removed_messages);
        if let Some(id) = known.filter(|id| be.keeps_shared == Some(true) && e["visibility"] == "private" && st.is_shared(id)) {
            if be.lowering_fails {
                messages.push(json!({"code": "A099", "severity": "error", "message": "a synthetic refusal to lower the map"}));
            } else {
                st.share(&id, e, false);
                messages.push(json!({"code": "A077", "severity": "info", "message": "This publish took readers away from the map 'Map' and left it Private. When it answered, the rest of the map was not updated.", "fix": "Publish the map again."}));
            }
        }
        entry["messages"] = json!(messages);
        return entry;
    }
    let new = known.is_none();
    let id = known.unwrap_or_else(|| {
        let id = format!("00000000-0000-4000-9000-{:012}", st.maps.len() + 1);
        st.maps.push((key.clone(), id.clone()));
        id
    });
    st.share(&id, e, new);
    let layers: Vec<(String, String, String)> = e["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|l| {
            let dataset = match (l["dataset_id"].as_str(), l["dataset_key"].as_str()) {
                (Some(d), _) => d.to_string(),
                (None, Some(k)) => st.datasets.iter().find(|(d, _)| d == k).map(|(_, id)| id.clone()).unwrap_or_default(),
                _ => String::new(),
            };
            (l["key"].as_str().unwrap_or("").to_string(), dataset, l["display_name"].as_str().unwrap_or("").to_string())
        })
        .collect();
    st.map_layers.retain(|(k, _)| *k != key);
    st.map_layers.push((key.clone(), layers));
    entry["messages"] = json!(removed_messages.into_iter().chain(narrower).collect::<Vec<_>>());
    entry["map_id"] = json!(be.map_id.unwrap_or(&id));
    entry["visibility"] = json!("private");
    entry["groups"] = json!([{"id": FIELD_CREW, "name": "Field\u{1b} crew\nA"}]);
    let kept = be.styling_kept && e["styling"] != "replace";
    entry["styling"] = json!(if kept { "kept" } else { "applied" });
    if kept && let Some(messages) = entry["messages"].as_array_mut() {
        messages.push(json!({"code": "A070", "severity": "info", "message": "The map's styling was edited in GeoLens since the last publish that replaced it, so its styling was kept. The latest edit: Updated layer style by ann, 2026-12-16 09:00 UTC."}));
    }
    entry["links"] = json!({"viewer": format!("/maps/{id}"), "share": null, "embed": null});
    entry
}

/// As GeoLens: on a map the organization or everyone reads, a warning A056 for each layer whose
/// dataset, at the level the manifest leaves it, some of those readers can't read.
fn narrower_datasets(m: &Value, e: &Value, map_id: Option<&str>, st: &State) -> Vec<Value> {
    let level_of = |id: &str| st.level(id);
    let map_level = e["visibility"].as_str().map(str::to_string).or_else(|| map_id.and_then(level_of)).unwrap_or_default();
    if !matches!(map_level.as_str(), "internal" | "public") {
        return Vec::new();
    }
    let layers = e["layers"].as_array().into_iter().flatten();
    layers
        .filter_map(|l| {
            let key = l["dataset_key"].as_str();
            let planned = key
                .and_then(|k| m["datasets"].as_array().into_iter().flatten().find(|d| d["key"] == k))
                .and_then(|d| d["visibility"].as_str().map(str::to_string));
            let id = l["dataset_id"]
                .as_str()
                .map(str::to_string)
                .or_else(|| key.and_then(|k| st.datasets.iter().find(|(d, _)| d == k).map(|(_, id)| id.clone())));
            let level = planned.or_else(|| id.as_deref().and_then(level_of)).unwrap_or_else(|| "private".into());
            let read = level == "public" || (level == "internal" && map_level == "internal");
            let name = l["display_name"].as_str().unwrap_or("");
            (!read).then(|| {
                json!({"code": "A056", "severity": "warning", "layer": l["key"], "message": format!("Layer '{name}': the dataset '{name}' isn't shared with everyone who can see the map, so those who can't read it won't see the layer."), "fix": "Share the dataset in GeoLens, or lower the Sharing level."})
            })
        })
        .collect()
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
    assert!(error.contains("(A053)") && error.contains("\"accept\" listing \"A053\""), "{error}");
    assert!(server.applied().is_empty());
    assert!(server.paths().iter().any(|p| p.starts_with("POST /api/jobs/") && p.ends_with("/cancel")), "the unused upload is cancelled");
    assert_eq!(geolens_items(&s)[0].remote.as_ref().unwrap().dataset_id, None);

    let error = s.run("share.publishGeoLens", &json!({"layer": "pontos", "connection": c, "accept": ["A099"]})).unwrap_err();
    assert!(error.contains("\"accept\" listing \"A053\", \"A099\""), "another code doesn't accept it, and stays accepted: {error}");
    // The Messages pane says the codes too, and a value of the wrong kind which one it takes.
    let said = |s: &Session| s.notices.last().unwrap().text.clone();
    assert!(said(&s).contains("with \"accept\" listing \"A053\", \"A099\" to go ahead"), "{}", said(&s));
    assert!(s.run("share.publishGeoLens", &json!({"layer": "pontos", "connection": c, "accept": "A053"})).is_err());
    assert!(said(&s).ends_with("accept must be a list of warning codes such as \"A053\""), "{}", said(&s));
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
            datasets: Vec::new(),
            analyzed: String::new(),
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
    assert!(error.contains("each published to a server or analyzed for one"), "{error}");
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

/// The refusal at the limit says where an item that was only analyzed is found, as the pane doesn't
/// show it, and `share.jobs` gives the id that takes it out.
#[test]
fn an_analyzed_item_at_the_limit_stays_and_the_refusal_says_where_it_is() {
    let mut s = Session::new(Project::default());
    s.project.shared = (1..=MAX_ITEMS as u32).map(|i| item(i, true)).collect();
    for i in s.project.shared.iter_mut().filter(|i| i.id != 7) {
        i.remote.as_mut().unwrap().project = "p.rgis".into();
    }
    let error = make_room(&mut s).unwrap_err();
    for said in ["analyzed for one", "share.jobs", "\"published\": false", "the Shared Items pane doesn't show", "share.removeItem"] {
        assert!(error.contains(said), "{said}: {error}");
    }
    assert_eq!(s.project.shared.len(), MAX_ITEMS);

    let jobs = s.run("share.jobs", &json!({})).unwrap();
    let analyzed: Vec<&Value> = jobs["items"].as_array().unwrap().iter().filter(|i| i["published"] == false).collect();
    assert_eq!(analyzed.len(), 1);
    assert_eq!(analyzed[0]["id"], 7);
    s.run("share.removeItem", &json!({"item": analyzed[0]["id"]})).unwrap();
    make_room(&mut s).unwrap();
    assert_eq!(s.project.shared.len(), MAX_ITEMS - 1);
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
    // The item goes with its map's new name, and back.
    s.run("map.rename", &json!({"name": "Original"})).unwrap();
    assert_eq!(s.run("share.publishGeoLens", &params).unwrap()["datasetId"], "dataset-1");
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
    s.run("map.activate", &json!({"name": "Original"})).unwrap();
    assert_eq!(s.run("share.analyzeGeoLens", &named).unwrap()["datasetKey"], first["datasetKey"]);
    s.run("map.activate", &json!({"name": "Map"})).unwrap();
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
    assert_eq!(s.map().name, "Map");
    assert_eq!(s.run("share.publishGeoLens", &params).unwrap()["datasetId"], "dataset-1");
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
    assert_eq!(s.run("share.analyzeGeoLens", &params).unwrap()["datasetKey"], first["datasetKey"]);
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
                    // Its map renamed, the item has its layer; its map gone, either could be it.
                    let gone = !s.project.maps.iter().any(|m| m.name == map);
                    let whose = if gone && layer == namesake { "matches two layers named pontos" } else { "is pontos's" };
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
    // As a deleted map leaves it, and as an older RustGIS saved it after the rename.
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
fn a_map_names_the_date_fields_of_the_layers_it_uploads_in_one_notice() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-dates");
    let (mut s, c) = map_session(&server, &d);
    for (name, hidden) in [("dated", false), ("unseen", true), ("opened", false)] {
        add_layer(&mut s, &d, name, POINTS);
        s.run("edit.addField", &json!({"layer": name, "name": "built", "type": "date"})).unwrap();
        s.map_mut().layers.iter_mut().find(|l| l.name == name).unwrap().visible = !hidden;
    }
    let said = |s: &mut Session, publish: bool| -> Vec<String> {
        let mark = s.notice_mark();
        if publish {
            publish_map(s, &c, json!({})).unwrap();
        } else {
            analyze_map(s, &c);
        }
        s.notices_since(mark)
            .iter()
            .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ChangedDateType))
            .map(|n| n.text.clone())
            .collect()
    };
    let map = s.map().name.clone();
    let expected = [format!(
        "{map}: 2 date fields arrive as a date and time at midnight UTC, as FlatGeobuf has no date type: 'built' of opened, 'built' of dated"
    )];
    assert_eq!(said(&mut s, false), expected, "one notice, without the hidden layer, which is left out");
    assert_eq!(said(&mut s, true), expected, "Publish says it too");
    server.behaviour.lock().unwrap().only_gpkg = true;
    assert_eq!(said(&mut s, false), Vec::<String>::new(), "a GeoPackage keeps dates");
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
        assert!(
            error.contains("A warning without a code such as A053 can't be accepted") && !error.contains("\"accept\" listing"),
            "{error}"
        );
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
    assert!(error.contains("81 more warning(s) not shown") && error.contains("\"accept\" listing \"A053\", \"A054\""), "{error}");
    // The 101st warning, past those accepted, still stops the publish.
    let error = s.run("share.publishGeoLens", &json!({"connection": c, "accept": ["A053"]})).unwrap_err();
    assert!(error.contains("(A054)") && !error.contains("(A053)"), "{error}");
    assert!(error.contains("\"accept\" listing \"A053\", \"A054\""), "{error}");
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
    // In a renamed map, it goes on with the dataset.
    s.run("map.rename", &json!({"name": "Plan"})).unwrap();
    let again = s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos 2020"})).unwrap();
    assert_eq!(again["datasetId"], "dataset-1");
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

/// A session with two point layers, one classed by `name`, and a saved project with the map's
/// shared item.
#[cfg(not(target_arch = "wasm32"))]
fn map_session(server: &GeoLens, d: &Dir) -> (Session, Value) {
    let (mut s, c) = session(server, d);
    let source = d.0.join("outros.geojson");
    std::fs::write(&source, POINTS).unwrap();
    s.run("layer.addData", &json!({"path": source})).unwrap();
    let m = s.project.map_mut();
    let id = m.layers.iter().find(|l| l.name == "outros").unwrap().id;
    let l = m.layer_mut(id).unwrap();
    let base = rustgis_map::symbology::Symbol::default_for(rustgis_data::GeometryType::Point, 0);
    l.renderer = rustgis_map::symbology::Renderer::unique(&l.dataset, &[], "name", rustgis_map::Ramp::Greys, base).unwrap();
    let analyzed = s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    assert_eq!(
        analyzed["layers"].as_array().unwrap().iter().map(|l| l["shows"].as_str().unwrap()).collect::<Vec<_>>(),
        ["upload", "upload"]
    );
    s.run("project.save", &json!({"path": d.0.join("m.rgis")})).unwrap();
    (s, c)
}

/// Publishes the map in view, with `more` parameters.
#[cfg(not(target_arch = "wasm32"))]
fn publish_map(s: &mut Session, c: &Value, more: Value) -> Result<Value, String> {
    let mut p = json!({"connection": c, "target": "webMap"});
    p.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    s.run("share.publishGeoLens", &p)
}

/// Analyzes the map in view and saves the project, as a publish needs after a change to its layers.
#[cfg(not(target_arch = "wasm32"))]
fn analyze_map(s: &mut Session, c: &Value) -> Value {
    let analyzed = s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    s.run("project.save", &json!({})).unwrap();
    analyzed
}

#[cfg(not(target_arch = "wasm32"))]
fn add_layer(s: &mut Session, d: &Dir, name: &str, geojson: &str) {
    let path = d.0.join(format!("{name}.geojson"));
    std::fs::write(&path, geojson).unwrap();
    s.run("layer.addData", &json!({"path": path})).unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
fn map_remote(s: &Session) -> RemoteItem {
    map_items(s)[0].remote.clone().unwrap()
}

#[cfg(not(target_arch = "wasm32"))]
fn map_items(s: &Session) -> Vec<SharedItem> {
    s.project.shared.iter().filter(|i| i.kind == "geolensMap").cloned().collect()
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_map_publish_sends_the_datasets_then_the_map_and_updates_the_same_map() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let before = scratch_folders();
    let server = GeoLens::new();
    let d = dir("map");
    let (mut s, c) = map_session(&server, &d);
    let key = map_items(&s)[0].remote.as_ref().unwrap().dataset_key.clone();
    server.forget();

    let first = s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    assert_eq!(first["status"], "created", "{first}");
    let map_id = first["mapId"].as_str().unwrap().to_string();
    let origin = server.api.trim_end_matches("/api");
    assert_eq!(first["link"], format!("{origin}/maps/{map_id}"));
    assert_eq!(
        first["datasets"].as_array().unwrap().iter().map(|r| r["status"].as_str().unwrap()).collect::<Vec<_>>(),
        ["created", "created"]
    );
    // One dry run of both, then both, then the map alone: GeoLens refuses a map whose datasets the
    // same request changes.
    let manifests: Vec<Value> = server.asked().iter().filter(|a| a.path == "/api/ingest/manifest/apply").map(Asked::json).collect();
    let shape: Vec<(bool, usize, usize)> = manifests
        .iter()
        .map(|m| (m["dry_run"] == true, m["datasets"].as_array().map_or(0, Vec::len), m["maps"].as_array().map_or(0, Vec::len)))
        .collect();
    assert_eq!(shape, [(true, 2, 1), (false, 2, 1), (false, 0, 1)]);
    let entry = &manifests[2]["maps"][0];
    assert_eq!(entry["key"], key);
    assert_eq!(
        entry["layers"].as_array().unwrap().iter().map(|l| l["display_name"].as_str().unwrap()).collect::<Vec<_>>(),
        ["outros", "pontos"]
    );
    assert_eq!(entry["layers"][0]["style_config"]["mode"], "categorical");
    // A thumbnail drawn of the map, as Create Thumbnail draws one.
    let thumb = entry["thumbnail"].as_str().and_then(|t| t.strip_prefix("data:image/png;base64,")).expect("a PNG thumbnail");
    use base64::Engine;
    let png = base64::engine::general_purpose::STANDARD.decode(thumb).unwrap();
    assert!(png.starts_with(b"\x89PNG") && thumb.len() < 100_000, "{} characters", thumb.len());
    let item = &map_items(&s)[0];
    assert_eq!(item.remote.as_ref().unwrap().dataset_id.as_deref(), Some(map_id.as_str()));
    assert!(geolens_items(&s).iter().filter(|i| i.kind == "geolens").count() == 0, "a map's datasets keep no layer items");

    // After a style change the same map key goes again, and the server updates that map.
    let m = s.project.map_mut();
    let id = m.layers.iter().find(|l| l.name == "pontos").unwrap().id;
    let l = m.layer_mut(id).unwrap();
    l.renderer = rustgis_map::symbology::Renderer::Single(rustgis_map::symbology::Symbol {
        fill: rustgis_map::Rgba::rgb(0, 128, 0),
        ..rustgis_map::symbology::Symbol::default_for(rustgis_data::GeometryType::Point, 0)
    });
    // A republish keeps the server's thumbnail: a key can't replace it, even with the map's own.
    s.project.map_mut().thumbnail = Some("/9j/4AAQSkZJRg==".into());
    s.run("project.save", &json!({"path": d.0.join("m.rgis")})).unwrap();
    server.forget();
    let second = s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    assert_eq!((second["status"].as_str(), second["mapId"].as_str()), (Some("updated"), Some(map_id.as_str())), "{second}");
    let applied = server.applied();
    assert_eq!(applied[1]["maps"][0]["key"], key);
    assert_eq!(applied[1]["maps"][0]["layers"][1]["paint"]["circle-color"], "#008000");
    assert_eq!(applied[1]["maps"][0].get("thumbnail"), None);
    // With a full-access key, the map's own thumbnail replaces the server's; a drawn one doesn't.
    server.behaviour.lock().unwrap().key = false;
    server.forget();
    s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    assert_eq!(server.applied()[1]["maps"][0]["thumbnail"], "data:image/jpeg;base64,/9j/4AAQSkZJRg==");
    s.project.map_mut().thumbnail = None;
    s.run("project.save", &json!({"path": d.0.join("m.rgis")})).unwrap();
    server.forget();
    s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    assert_eq!(server.applied()[1]["maps"][0].get("thumbnail"), None);
    // GeoLens hides the thumbnail of a map whose layers changed, so a new one is drawn; a key,
    // which can't replace it, says so.
    for key in [false, true] {
        server.behaviour.lock().unwrap().key = key;
        let extra = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"n":1},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
        add_layer(&mut s, &d, &format!("extra-{key}"), extra);
        analyze_map(&mut s, &c);
        server.forget();
        let mark = s.notices.len();
        s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
        assert_eq!(server.applied()[1]["maps"][0].get("thumbnail").is_some(), !key);
        assert_eq!(s.notices[mark..].iter().any(|n| n.text.contains("may show no thumbnail")), key);
    }
    assert_eq!(map_items(&s).len(), 1);
    assert_eq!(scratch_folders(), before, "a temporary file is left");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_map_analyze_says_each_layers_features_fields_and_definition_query_without_sending_them() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-analyze-rows");
    let (mut s, c) = session(&server, &d);
    s.run("layer.definitionQuery", &json!({"layer": "pontos", "where": "n = 1"})).unwrap();
    server.forget();
    let analyzed = s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    assert_eq!(server.paths(), ["GET /api/capabilities/"], "Analyze reads the capabilities and sends nothing");
    let pontos = &analyzed["layers"][0];
    assert_eq!((pontos["name"].as_str(), pontos["features"].as_u64()), (Some("pontos"), Some(2)), "{pontos}");
    let fields: Vec<&str> = pontos["fields"].as_array().unwrap().iter().filter_map(|f| f["name"].as_str()).collect();
    assert_eq!(fields, ["n", "name"]);
    assert_eq!(pontos["definitionQuery"], "n = 1");
    let said: Vec<&str> = s.notices.iter().map(|n| n.text.as_str()).collect();
    assert!(said.iter().any(|t| t.contains("definition queries of pontos leave rows out")), "{said:?}");
    assert!(said.iter().any(|t| t.contains("fields hidden in the attribute table are published too")), "{said:?}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_renamed_map_republishes_to_the_same_map_and_datasets_even_after_undo() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-rename");
    let (mut s, c) = map_session(&server, &d);
    let first = s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    let analyzed = map_remote(&s).analyzed;
    let datasets = |out: &Value| out["datasets"].as_array().unwrap().iter().map(|r| r["datasetId"].clone()).collect::<Vec<_>>();
    let map_name = s.map().name.clone();
    s.run("map.rename", &json!({"name": "Atlas 2026"})).unwrap();
    s.run("project.save", &json!({})).unwrap();
    let renamed = s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    assert_eq!((renamed["status"].as_str(), &renamed["mapId"]), (Some("updated"), &first["mapId"]), "{renamed}");
    assert_eq!(datasets(&renamed), datasets(&first));
    assert_eq!(server.state.lock().unwrap().maps.len(), 1, "no second map");
    assert_eq!(map_items(&s).len(), 1);
    assert_eq!(map_remote(&s).analyzed, analyzed);
    // Undone, the map has its old name back and its item follows it.
    assert!(s.undo());
    assert_eq!(s.map().name, map_name);
    s.run("project.save", &json!({})).unwrap();
    let undone = s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    assert_eq!(&undone["mapId"], &first["mapId"], "{undone}");
    assert_eq!(datasets(&undone), datasets(&first));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_layer_given_a_deleted_layers_id_doesnt_take_over_its_map_layer_on_an_edited_map() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-reused-layer");
    let (mut s, c) = map_session(&server, &d);
    s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    server.behaviour.lock().unwrap().styling_kept = true;
    let x_id = s.map().layers.iter().find(|l| l.name == "outros").unwrap().id;
    s.run("layer.remove", &json!({"layer": "outros"})).unwrap();
    let wells = d.0.join("wells.geojson");
    std::fs::write(&wells, POINTS).unwrap();
    s.run("layer.addData", &json!({"path": wells})).unwrap();
    // As a project from before ids were kept may have it: the new layer holds the deleted one's id.
    let new_id = s.map().layers.iter().find(|l| l.name == "wells").unwrap().id;
    s.project.map_mut().layer_mut(new_id).unwrap().id = x_id;
    analyze_map(&mut s, &c);
    server.forget();
    // The deleted layer leaves the map, which asks; the new one is new, not the old one moved.
    let error = s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap_err();
    assert!(error.contains("Layer 'outros' is no longer in the map") && error.contains("(A059)"), "{error}");
    assert!(server.applied().is_empty());
    s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap", "accept": ["A059"]})).unwrap();
    let layers = server.applied().last().unwrap()["maps"][0]["layers"].clone();
    let wells = layers.as_array().unwrap().iter().find(|l| l["display_name"] == "wells").unwrap();
    let key = wells["key"].as_str().unwrap();
    assert!(key.starts_with(&format!("layer-{x_id}-")), "{key}");
    assert!(wells["dataset_key"].as_str().unwrap().ends_with(&key[format!("layer-{x_id}").len()..]), "{wells}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_republish_says_when_geolens_kept_its_edited_styling_and_can_replace_it() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-styling");
    let (mut s, c) = map_session(&server, &d);
    s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    server.behaviour.lock().unwrap().styling_kept = true;
    s.notices.clear();
    let kept = s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    assert_eq!(kept["styling"], "kept");
    let said: Vec<&str> = s.notices.iter().map(|n| n.text.as_str()).collect();
    let note: Vec<&&str> = said.iter().filter(|t| t.contains("GeoLens kept the styling edited there")).collect();
    assert_eq!(note.len(), 1, "{said:?}");
    for part in [
        "each existing layer's style, labels, pop-up",
        "The data, the layers added and the layers removed were published",
        "kept their places in the map's order: a new layer takes a place a removed one left",
        "\"styling\": \"replace\"",
        "by ann, 2026-12-16 09:00 UTC",
    ] {
        assert!(note[0].contains(part), "{part}: {}", note[0]);
    }
    assert_eq!(said.iter().filter(|t| t.contains("(A070)")).count(), 0, "the server's A070 is said once, in the note: {said:?}");
    assert!(kept["messages"].as_array().unwrap().iter().any(|m| m["code"] == "A070"), "and kept in the result's messages");
    assert_eq!(server.applied().last().unwrap()["maps"][0]["styling"], "replace_if_unedited");
    server.forget();
    s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap", "styling": "replace"})).unwrap();
    let sent: Vec<Value> = server.applied().iter().filter_map(|m| m.get("maps").cloned()).collect();
    assert!(!sent.is_empty() && sent.iter().all(|m| m[0]["styling"] == "replace"), "{sent:?}");
    assert!(
        s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap", "styling": "keep"})).unwrap_err().contains("styling is")
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_map_republish_stops_before_taking_a_layer_off_the_map_until_accepted() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-removed-layer");
    let (mut s, c) = map_session(&server, &d);
    s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    s.run("layer.remove", &json!({"layer": "outros"})).unwrap();
    let analyzed = analyze_map(&mut s, &c);
    assert_eq!(analyzed["removedLayers"][0]["name"], "outros", "{analyzed}");

    server.forget();
    let error = s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap_err();
    assert!(error.contains("Layer 'outros' is no longer in the map") && error.contains("\"A059\""), "{error}");
    assert!(server.applied().is_empty(), "only the dry run was sent");

    // Stopped again by another warning, it says both codes: the first is needed again.
    server.behaviour.lock().unwrap().warnings = vec!["A053"];
    let error = publish_map(&mut s, &c, json!({"accept": ["A059"]})).unwrap_err();
    assert!(!error.contains("(A059)") && error.contains("\"accept\" listing \"A053\", \"A059\""), "{error}");
    server.behaviour.lock().unwrap().warnings.clear();

    server.forget();
    let done = s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap", "accept": ["A059"]})).unwrap();
    assert_eq!(done["status"], "updated", "{done}");
    assert_eq!(server.applied().last().unwrap()["maps"][0]["layers"].as_array().unwrap().len(), 1);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_code_said_of_many_layers_is_one_line_naming_them_with_a_removed_layer_first() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-grouped");
    let (mut s, c) = map_session(&server, &d);
    for n in ["c", "d", "e", "f", "g"] {
        let path = d.0.join(format!("{n}.geojson"));
        std::fs::write(&path, POINTS).unwrap();
        s.run("layer.addData", &json!({"path": path})).unwrap();
    }
    s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    s.run("project.save", &json!({})).unwrap();
    let first = s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    let dataset_ids: Vec<String> =
        first["datasets"].as_array().unwrap().iter().map(|r| r["datasetId"].as_str().unwrap().to_string()).collect();
    assert_eq!(dataset_ids.len(), 7);
    // Shared with the organization in GeoLens; its datasets stay private.
    server.state.lock().unwrap().share(first["mapId"].as_str().unwrap(), &json!({"visibility": "internal"}), false);
    s.run("layer.remove", &json!({"layer": "outros"})).unwrap();
    analyze_map(&mut s, &c);

    let error = s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap_err();
    let removed = error.find("Layer 'outros' is no longer in the map").unwrap_or(usize::MAX);
    let shared = error.find("the datasets of layers ").unwrap_or(0);
    assert!(removed < shared, "the removed layer comes first: {error}");
    assert_eq!(error.matches("(A056)").count(), 1, "one line for the code: {error}");
    assert!(error.contains("and 1 more aren't shared with everyone who can see the map"), "{error}");
    // Accepting what the shared map's readers miss still stops at the removed layer.
    let error = s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap", "accept": ["A056"]})).unwrap_err();
    assert!(error.contains("(A059)") && !error.contains("(A056)"), "{error}");

    let done = s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap", "accept": ["A056", "A059"]})).unwrap();
    let messages = done["messages"].as_array().unwrap();
    assert_eq!(messages.iter().filter(|m| m["code"] == "A056").count(), 6, "{messages:?}");
    assert!(messages.iter().any(|m| m["code"] == "A056" && m["layer"] == "c"), "each by its layer: {messages:?}");
    let st = server.state.lock().unwrap();
    for id in &dataset_ids {
        assert_eq!(st.visibility.iter().find(|(i, _)| i == id).map(|(_, l)| l.as_str()), Some("private"), "{id} stays private");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_dataset_warning_names_its_layer_after_the_server() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-warn-one");
    let (mut s, c) = map_session(&server, &d);
    s.run("layer.remove", &json!({"layer": "outros"})).unwrap();
    analyze_map(&mut s, &c);
    server.behaviour.lock().unwrap().warnings = vec!["A053"];
    let error = s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap_err();
    assert!(error.contains(&format!("{}: pontos: a synthetic warning (A053)", server.api)), "{error}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_publish_offers_no_more_codes_than_accept_takes() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-many-codes");
    let (mut s, c) = map_session(&server, &d);
    let codes: Vec<&'static str> = (100..165).map(|n| &*format!("A{n}").leak()).collect();
    server.behaviour.lock().unwrap().warnings = codes.clone();
    // Those accepted already count too.
    for accept in [&codes[..0], &codes[..60]] {
        let error = publish_map(&mut s, &c, json!({"accept": accept})).unwrap_err();
        assert!(error.contains("at most 64 different warning codes") && !error.contains("\"accept\""), "{error}");
    }
    server.behaviour.lock().unwrap().warnings.pop();
    assert!(publish_map(&mut s, &c, json!({})).unwrap_err().contains("\"accept\" listing \"A100\", "));
    assert!(server.applied().is_empty(), "published after a warning");
    publish_map(&mut s, &c, json!({"accept": codes[..64]})).unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_map_publish_stops_at_a_dry_run_warning_and_on_a_server_without_maps() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-warn");
    let (mut s, c) = map_session(&server, &d);
    server.behaviour.lock().unwrap().warnings = vec!["A053"];
    server.forget();
    let error = s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap_err();
    assert!(error.contains("A053") && error.contains("accept"), "{error}");
    // Each warning begins with the server, which is where a pane splits them; the layers' one is
    // one warning naming both.
    let said = error.strip_prefix(crate::cmd::geolens::STOPPED_AT_WARNINGS).unwrap();
    assert!(said.split("; ").all(|w| w.starts_with(&server.api)), "{error}");
    assert!(said.contains("layers 'outros' and 'pontos'") || said.contains("layers 'pontos' and 'outros'"), "{error}");
    assert!(server.applied().is_empty(), "published after a warning");
    let done = s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap", "accept": ["A053"]})).unwrap();
    assert_eq!(done["status"], "created", "{done}");

    server.behaviour.lock().unwrap().version = "1.35.2";
    server.forget();
    let error = s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap_err();
    assert!(error.contains("1.36"), "{error}");
    assert!(server.applied().is_empty());
    let error = s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap", "layer": "pontos"})).unwrap_err();
    assert!(error.contains("name the map"), "{error}");
}

/// Adds the raster layer dem, of two bands.
#[cfg(not(target_arch = "wasm32"))]
fn add_raster(s: &mut Session) -> u32 {
    let transform = rustgis_data::raster::GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
    let r = rustgis_data::raster::Raster::new(
        "dem",
        2,
        2,
        vec![vec![1.0, 2.0, 3.0, 4.0], vec![10.0, 20.0, 30.0, 40.0]],
        transform,
        rustgis_data::raster::Crs::LonLat,
        None,
        rustgis_data::raster::ColorHint::Gray,
        "Float32",
    )
    .unwrap();
    let tif = rustgis_data::raster::geotiff::write(&r, 0).unwrap();
    s.map_mut().add_raster("dem", rustgis_map::RasterLayer::from_bytes(r, "dem.tif", tif))
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_of_rasters_publishes_to_a_server_that_takes_no_vector_format() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-raster-only");
    let (mut s, c) = session(&server, &d);
    s.run("layer.remove", &json!({"layer": "pontos"})).unwrap();
    add_raster(&mut s);
    s.run("project.save", &json!({"path": d.0.join("r.rgis")})).unwrap();
    server.behaviour.lock().unwrap().no_vector = true;
    analyze_map(&mut s, &c);
    assert_eq!(publish_map(&mut s, &c, json!({})).unwrap()["status"], "created");

    // Features can't go there, which is said before anything is sent, a raster above them too.
    let refused = "the server takes neither FlatGeobuf nor GeoPackage uploads (publish.format)";
    add_layer(&mut s, &d, "x", POINTS);
    add_raster(&mut s);
    assert_eq!(s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap_err(), refused);
    server.behaviour.lock().unwrap().no_vector = false;
    analyze_map(&mut s, &c);
    server.behaviour.lock().unwrap().no_vector = true;
    server.forget();
    assert_eq!(publish_map(&mut s, &c, json!({})).unwrap_err(), refused);
    assert_eq!(server.paths(), ["GET /api/capabilities/"]);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_map_publish_sends_a_raster_layer_as_a_cloud_optimised_geotiff() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let before = scratch_folders();
    let server = GeoLens::new();
    let d = dir("map-raster");
    let (mut s, c) = session(&server, &d);
    let id = add_raster(&mut s);
    // The layer draws its second band: that is the band published.
    s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().style.renderer =
        rustgis_map::RasterRenderer::Stretch { band: 1, ramp: rustgis_map::Ramp::Viridis, invert: false, stops: None };
    s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("r.rgis")})).unwrap();
    // A server that takes no GeoTIFF can't have the raster: Analyze says so, and Publish refuses.
    server.behaviour.lock().unwrap().tif = false;
    let analyzed = s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    let errors: Vec<&str> =
        analyzed["messages"].as_array().unwrap().iter().filter(|m| m["severity"] == "error").filter_map(|m| m["code"].as_str()).collect();
    assert_eq!(errors, ["A011"], "{analyzed}");
    server.forget();
    let error = s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap_err();
    assert!(error.contains("dem") && error.contains("A011"), "{error}");
    assert!(server.paths().iter().all(|p| !p.contains("/ingest/")), "nothing is uploaded");
    server.behaviour.lock().unwrap().tif = true;
    s.run("project.save", &json!({"path": d.0.join("r.rgis")})).unwrap();
    server.forget();
    let done = s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    assert_eq!(done["status"], "created", "{done}");
    let applied = server.applied();
    let sources: Vec<(String, String)> = applied[0]["datasets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| (d["title"].as_str().unwrap().to_string(), d["sources"][0]["type"].as_str().unwrap().to_string()))
        .collect();
    assert_eq!(sources, [("dem".to_string(), "raster_cog".to_string()), ("pontos".to_string(), "vector".to_string())]);
    let upload = server
        .asked()
        .into_iter()
        .find(|a| a.path == "/api/ingest/upload" && String::from_utf8_lossy(&a.body).contains("filename=\"dem.tif\""))
        .expect("the raster goes as a .tif");
    let body = &upload.body;
    let from = body.windows(4).position(|w| w == b"II*\0" || w == b"MM\0*").unwrap();
    let to = body.windows(4).rposition(|w| w == b"\r\n--").unwrap();
    let sent = rustgis_data::raster::read_tiff_with_sidecar("dem.tif", &body[from..to], None).unwrap();
    assert_eq!((sent.bands.len(), sent.bands[0].data.clone()), (1, vec![10.0, 20.0, 30.0, 40.0]));
    assert_eq!(applied[1]["maps"][0]["layers"].as_array().unwrap().len(), 2);
    assert_eq!(scratch_folders(), before, "a temporary file is left");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_map_publish_sends_the_features_a_layers_definition_query_keeps() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-query");
    let (mut s, c) = map_session(&server, &d);
    s.run("layer.definitionQuery", &json!({"layer": "outros", "where": "n = 1"})).unwrap();
    analyze_map(&mut s, &c);
    let published = s.run("share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    let rows: Vec<(&str, u64, u64)> = published["datasets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["layer"].as_str().unwrap(), r["features"].as_u64().unwrap(), r["filtered"].as_u64().unwrap()))
        .collect();
    assert_eq!(rows, [("outros", 1, 1), ("pontos", 2, 0)], "{published}");
    // The rows are filtered before they go, so the map's layer needs no filter of its own.
    let layers = &server.applied()[1]["maps"][0]["layers"];
    assert!(layers.as_array().unwrap().iter().all(|l| l["filter"].is_null()), "{layers}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_map_publish_sends_only_what_analyze_listed() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-listed");
    let (mut s, c) = map_session(&server, &d);
    let save = |s: &mut Session| s.run("project.save", &json!({})).unwrap();
    let pontos = s.map().layers.iter().find(|l| l.name == "pontos").unwrap().id;
    // Each of these sends something Analyze didn't list, or shows what was listed as hidden.
    type Change = (&'static str, fn(&mut Session, &Dir));
    let changes: [Change; 5] = [
        ("a layer added", |s, d| add_layer(s, d, "novos", POINTS)),
        ("a definition query taken off", |s, _| {
            s.run("layer.definitionQuery", &json!({"layer": "pontos", "where": ""})).unwrap();
        }),
        ("a field added", |s, _| {
            s.run("edit.addField", &json!({"layer": "pontos", "name": "secret", "type": "text"})).unwrap();
        }),
        ("a layer shown", |s, _| {
            s.run("layer.visibility", &json!({"layer": "pontos", "visible": true})).unwrap();
        }),
        ("a layer renamed", |s, _| {
            s.run("layer.rename", &json!({"layer": "pontos", "name": "wells"})).unwrap();
        }),
    ];
    s.run("layer.definitionQuery", &json!({"layer": "pontos", "where": "n = 1"})).unwrap();
    s.run("layer.visibility", &json!({"layer": "pontos", "visible": false})).unwrap();
    let analyze = |s: &mut Session| {
        s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap", "includeHidden": [pontos]})).unwrap();
        save(s);
    };
    analyze(&mut s);
    for (what, change) in changes {
        change(&mut s, &d);
        save(&mut s);
        server.forget();
        let error = publish_map(&mut s, &c, json!({})).unwrap_err();
        assert!(error.starts_with("(publish.changed)"), "{what}: {error}");
        assert!(server.asked().is_empty(), "{what}: {:?}", server.paths());
        analyze(&mut s);
    }
    // Analyzed and not saved, the file doesn't hold the keys yet.
    add_layer(&mut s, &d, "mais", POINTS);
    s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    server.forget();
    assert!(publish_map(&mut s, &c, json!({})).unwrap_err().contains("save the project first"));
    assert!(server.asked().is_empty(), "{:?}", server.paths());
    save(&mut s);
    publish_map(&mut s, &c, json!({})).unwrap();
    // The layers' order and styles aren't a part of the list.
    s.run("layer.color", &json!({"layer": "mais", "color": "#008000"})).unwrap();
    s.project.map_mut().layers.reverse();
    publish_map(&mut s, &c, json!({})).unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_left_out_layer_turned_on_after_analyze_stops_the_publish() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-turned-on");
    let (mut s, c) = map_session(&server, &d);
    let show = |s: &mut Session, on: bool| s.run("layer.visibility", &json!({"layer": "outros", "visible": on})).unwrap();
    add_layer(&mut s, &d, "drafts", POINTS);
    s.run("group.add", &json!({"name": "internal", "layers": ["drafts"]})).unwrap();
    s.run("group.set", &json!({"group": "internal", "visible": false})).unwrap();
    show(&mut s, false);
    let analyzed = analyze_map(&mut s, &c);
    let left_out = analyzed["layers"].as_array().unwrap().iter().filter(|l| l["shows"] == "leftOut").count();
    assert_eq!(left_out, 2, "{analyzed}");
    let refused = |s: &mut Session, what: &str| {
        s.run("project.save", &json!({})).unwrap();
        server.forget();
        let error = publish_map(s, &c, json!({})).unwrap_err();
        assert!(error.starts_with("(publish.changed)"), "{what}: {error}");
        assert!(server.asked().is_empty(), "{what}: {:?}", server.paths());
    };
    show(&mut s, true);
    refused(&mut s, "a layer turned on");
    show(&mut s, false);
    s.run("group.set", &json!({"group": "internal", "visible": true})).unwrap();
    refused(&mut s, "a layer's group turned on");
    // As Analyze listed it again, it goes.
    s.run("group.set", &json!({"group": "internal", "visible": false})).unwrap();
    publish_map(&mut s, &c, json!({})).unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_map_publish_shares_only_as_told_and_stops_before_others_can_read_it() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-sharing");
    let (mut s, c) = map_session(&server, &d);
    let entries = |server: &GeoLens| -> Vec<Value> {
        let applied = server.applied();
        applied[0]["datasets"].as_array().unwrap().iter().chain(applied[1]["maps"].as_array().unwrap()).cloned().collect()
    };
    // What a publish makes for others to read stops it, by level or by group.
    for (named, readers) in [
        (json!({"sharing": "internal"}), "everyone in the organization"),
        (json!({"sharing": "public"}), "visible to everyone"),
        (json!({"shareWithGroups": ["Field crew"]}), "the groups Field crew"),
        (json!({"sharing": "private", "shareWithGroups": [FIELD_CREW]}), "the groups Field crew"),
    ] {
        server.forget();
        let error = publish_map(&mut s, &c, named.clone()).unwrap_err();
        assert!(error.contains(readers) && error.contains("\"accept\" listing \"A057\""), "{named}: {error}");
        assert!(error.contains("the new map will be visible to"), "{named}: {error}");
        assert!(server.applied().is_empty(), "{named}");
        assert_eq!(server.paths().iter().filter(|p| p.ends_with("/cancel")).count(), 2, "{named}: its uploads are cancelled");
    }
    // A group the login can't share with, or a name that isn't a list of them, before any upload.
    server.forget();
    let error = publish_map(&mut s, &c, json!({"shareWithGroups": ["Nobody"]})).unwrap_err();
    assert!(error.contains("no group 'Nobody'") && error.contains("Field crew, Office"), "{error}");
    assert_eq!(server.paths(), ["GET /api/capabilities/"]);
    for bad in [json!("Field crew"), json!([1]), json!([""])] {
        assert!(publish_map(&mut s, &c, json!({"shareWithGroups": bad})).unwrap_err().contains("shareWithGroups must be a list"));
    }

    // Nothing named: nothing sent, so the server makes it private.
    server.forget();
    publish_map(&mut s, &c, json!({})).unwrap();
    assert!(entries(&server).iter().all(|e| e.get("visibility").is_none() && e.get("groups").is_none()), "{:?}", entries(&server));

    // Named, on what is there already: the level and the groups' ids, on the map and its datasets.
    server.forget();
    publish_map(&mut s, &c, json!({"sharing": "internal", "shareWithGroups": ["Field crew"]})).unwrap();
    assert!(entries(&server).iter().all(|e| e["visibility"] == "internal" && e["groups"] == json!([FIELD_CREW])));
    // Named none: the level goes on being the server's, whatever the last publish sent.
    server.forget();
    publish_map(&mut s, &c, json!({})).unwrap();
    assert!(entries(&server).iter().all(|e| e.get("visibility").is_none() && e.get("groups").is_none()));
    server.forget();
    publish_map(&mut s, &c, json!({"shareWithGroups": []})).unwrap();
    assert!(entries(&server).iter().all(|e| e["groups"] == json!([])));

    // A layer new to a shared map, with the level named, asks for its own dataset.
    add_layer(&mut s, &d, "novos", POINTS);
    analyze_map(&mut s, &c);
    server.forget();
    let error = publish_map(&mut s, &c, json!({"sharing": "internal"})).unwrap_err();
    assert!(
        error.contains("novos: its new dataset will be visible to everyone in the organization") && !error.contains("the new map"),
        "{error}"
    );
    publish_map(&mut s, &c, json!({"sharing": "internal", "accept": ["A057"]})).unwrap();

    // A description goes only when it is given, so the server keeps its own.
    assert_eq!(server.applied()[1]["maps"][0].get("description"), None);
    server.forget();
    publish_map(&mut s, &c, json!({"description": " Bus and rail stops. "})).unwrap();
    assert_eq!(server.applied()[1]["maps"][0]["description"], "Bus and rail stops.");
    server.forget();
    publish_map(&mut s, &c, json!({"description": "  "})).unwrap();
    assert_eq!(server.applied()[1]["maps"][0].get("description"), None);
    for (bad, says) in [(json!(3), "must be text"), (json!("x".repeat(2001)), "2001 characters. The limit is 2000")] {
        assert!(publish_map(&mut s, &c, json!({"description": bad})).unwrap_err().contains(says));
    }

    let error = publish_map(&mut s, &c, json!({"sharing": "everyone"})).unwrap_err();
    assert!(error.contains("\"public\" (everyone)"), "{error}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geolens_commands_refuse_a_parameter_of_the_other_target_or_command() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-parameters");
    let (mut s, c) = map_session(&server, &d);
    s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap();
    s.run("project.save", &json!({})).unwrap();
    let (analyze, publish) = ("share.analyzeGeoLens", "share.publishGeoLens");
    let value = |key: &str| match key {
        "asNew" | "update" => json!(true),
        "accept" => json!(["A057"]),
        "shareWithGroups" => json!([]),
        "includeHidden" => json!(["pontos"]),
        "sharing" => json!("private"),
        "styling" => json!("replace"),
        "map" => json!("Map"),
        "layer" => json!("pontos"),
        _ => json!("text"),
    };
    server.forget();
    for (command, target, keys, says) in [
        (publish, "webLayer", &["map", "sharing", "shareWithGroups", "styling"][..], "a map's"),
        (analyze, "webLayer", &["map", "includeHidden"], "a map's"),
        (publish, "webMap", &["layer", "tags"], "a layer's"),
        (analyze, "webMap", &["layer"], "a layer's"),
        (publish, "webMap", &["asNew", "includeHidden"], "share.analyzeGeoLens's"),
        (publish, "webLayer", &["asNew", "includeHidden"], "share.analyzeGeoLens's"),
        (
            analyze,
            "webMap",
            &["update", "accept", "description", "tags", "sharing", "shareWithGroups", "styling"],
            "share.publishGeoLens's",
        ),
        (analyze, "webLayer", &["update", "accept", "description", "tags"], "share.publishGeoLens's"),
    ] {
        for key in keys {
            let error = s.run(command, &json!({"connection": c, "target": target, *key: value(key)})).expect_err(key);
            assert!(error.starts_with(key) && error.contains(says), "{command} {target} {key}: {error}");
        }
    }
    for old in ["web_map", "web_layer"] {
        let error = s.run(analyze, &json!({"connection": c, "target": old})).unwrap_err();
        assert!(error.contains("\"webMap\" or \"webLayer\""), "{error}");
    }
    assert!(server.asked().is_empty(), "{:?}", server.paths());
    // Null and false are as good as left out.
    s.run(publish, &json!({"connection": c, "layer": "pontos", "sharing": null, "asNew": false})).unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_publish_that_stops_part_way_is_marked_as_sent_and_finished_by_the_next() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    type Set = fn(&mut Behaviour);
    // How it stops; what it says; the datasets it says GeoLens took; those the item then knows to be
    // sent, and whether any was.
    let stops: [(&str, Set, &str, &[&str], usize, bool); 7] = [
        ("datasets-lost", |b| b.fail = Some(("datasets", 502)), "(publish.unconfirmed) ", &[], 2, true),
        ("datasets-refused", |b| b.fail = Some(("datasets", 422)), "422", &[], 0, false),
        ("one-refused", |b| b.refuse_title = Some("outros"), "outros: ", &["pontos (created)"], 1, true),
        ("job-failed", |b| b.job_fails = true, "import job ended failed", &["pontos (import failed)", "outros (import failed)"], 2, true),
        (
            "status-lost",
            |b| b.status_fails = true,
            "(publish.unconfirmed) ",
            &["pontos (import not known)", "outros (import not known)"],
            2,
            true,
        ),
        (
            "map-refused",
            |b| b.fail = Some(("maps", 409)),
            "The datasets were sent and the map wasn't",
            &["pontos (created)", "outros (created)"],
            2,
            true,
        ),
        ("map-lost", |b| b.fail = Some(("maps", 504)), "(publish.unconfirmed) ", &["pontos (created)", "outros (created)"], 2, true),
    ];
    for (name, set, says, sent, known, marked) in stops {
        let server = GeoLens::new();
        let d = dir(&format!("map-stop-{name}"));
        let (mut s, c) = map_session(&server, &d);
        set(&mut server.behaviour.lock().unwrap());
        let error = publish_map(&mut s, &c, json!({})).unwrap_err();
        assert!(error.contains(says), "{name}: {error}");
        assert_eq!(error.starts_with("(publish.unconfirmed) "), says == "(publish.unconfirmed) ", "{name}: {error}");
        assert!(!error.contains("Nothing was published") && !error.contains("still importing"), "{name}: {error}");
        assert_eq!(error.contains("Sent: "), !sent.is_empty(), "{name}: {error}");
        assert!(sent.iter().all(|d| error.contains(d)), "{name}: {error}");
        let r = map_remote(&s);
        assert_eq!(r.datasets.iter().filter(|d| d.sent).count(), known, "{name}: {r:?}");
        assert_eq!(!r.project.is_empty(), marked, "{name}: {r:?}");
        assert_eq!(s.dirty(), marked, "{name}: what was recorded is there to save");
        // Undo of an earlier step doesn't take it back, and the next publish makes nothing twice.
        s.run("project.save", &json!({})).unwrap();
        {
            let mut b = server.behaviour.lock().unwrap();
            (b.fail, b.refuse_title, b.job_fails, b.status_fails) = (None, None, false, false);
        }
        let done = publish_map(&mut s, &c, json!({})).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(done["mapId"].is_string(), "{name}: {done}");
        let st = server.state.lock().unwrap();
        assert_eq!((st.datasets.len(), st.maps.len()), (2, 1), "{name}: something was made twice");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_stopped_map_publish_names_every_dataset_it_sent() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-stop-many");
    let (mut s, c) = map_session(&server, &d);
    for n in 0..20 {
        add_layer(&mut s, &d, &format!("more{n}"), POINTS);
    }
    let analyzed = analyze_map(&mut s, &c);
    let layers: Vec<&str> = analyzed["layers"].as_array().unwrap().iter().map(|l| l["name"].as_str().unwrap()).collect();
    assert_eq!(layers.len(), 22);
    let mut statuses = vec!["complete"; 21];
    statuses.push("failed");
    server.state.lock().unwrap().statuses = statuses;
    let error = publish_map(&mut s, &c, json!({})).unwrap_err();
    // Only the sentence about what was sent: the failure is also among the problems before it.
    let sent = error.split_once("Sent: ").unwrap().1.split_once(". ").unwrap().0;
    let mut said: Vec<String> = layers[..21].iter().map(|l| format!("{l} (created)")).collect();
    said.push(format!("{} (import failed)", layers[21]));
    assert_eq!(sent, said.join(", "), "{error}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_publish_with_an_import_that_cant_be_confirmed_says_so_first() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-import-unconfirmed");
    let (mut s, c) = map_session(&server, &d);
    server.state.lock().unwrap().statuses = vec!["not_found"];
    let error = publish_map(&mut s, &c, json!({})).unwrap_err();
    assert!(error.starts_with("(publish.unconfirmed) ") && !error.contains(".."), "{error}");
    assert!(error.contains("(import not confirmed)") && error.contains("(created)") && error.contains("the map wasn't"), "{error}");
    assert!(map_remote(&s).datasets.iter().all(|d| d.sent));

    // The same when the map was written with its datasets.
    s.run("project.save", &json!({})).unwrap();
    publish_map(&mut s, &c, json!({})).unwrap();
    server.behaviour.lock().unwrap().unchanged = true;
    server.state.lock().unwrap().statuses = vec!["not_found"];
    let error = publish_map(&mut s, &c, json!({"sharing": "internal", "accept": ["A057"]})).unwrap_err();
    assert!(error.starts_with("(publish.unconfirmed) ") && error.contains("The map was published"), "{error}");
}

/// A map and its two datasets, published and shared with the organization, on a server that keeps
/// the datasets of shared maps shared and `lowers` maps first, or doesn't.
#[cfg(not(target_arch = "wasm32"))]
fn shared_map(name: &str, lowers: bool) -> (GeoLens, Dir, Session, Value) {
    let server = GeoLens::new();
    let d = dir(name);
    let (mut s, c) = map_session(&server, &d);
    publish_map(&mut s, &c, json!({"sharing": "internal", "accept": ["A057"]})).unwrap();
    server.behaviour.lock().unwrap().keeps_shared = Some(lowers);
    s.notices.clear();
    server.forget();
    (server, d, s, c)
}

/// The sharing levels of the server's map and datasets.
#[cfg(not(target_arch = "wasm32"))]
fn levels(server: &GeoLens) -> Vec<String> {
    server.state.lock().unwrap().visibility.iter().map(|(_, level)| level.clone()).collect()
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_shared_map_and_its_datasets_become_private_in_one_publish() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let (server, _d, mut s, c) = shared_map("map-private", true);
    let done = publish_map(&mut s, &c, json!({"sharing": "private"})).unwrap();
    assert_eq!(levels(&server), ["private"; 3]);
    let sent: Vec<(bool, bool)> = server.applied().iter().map(|m| (m.get("datasets").is_some(), m.get("maps").is_some())).collect();
    assert_eq!(sent, [(true, true), (false, true)], "the map goes with its datasets, and again once they are in");
    // The first answer's "not updated" no longer holds once the second wrote the map.
    assert_eq!(done["messages"], json!([]));
    assert!(!s.notices.iter().any(|n| n.text.contains("(A077)")), "{:?}", s.notices);

    // It does when the run stops before the second.
    let (server, _d, mut s, c) = shared_map("map-private-stop", true);
    server.behaviour.lock().unwrap().job_fails = true;
    s.run("layer.remove", &json!({"layer": "outros"})).unwrap();
    analyze_map(&mut s, &c);
    server.forget();
    let error = publish_map(&mut s, &c, json!({"sharing": "private", "accept": ["A059"]})).unwrap_err();
    assert!(error.contains("import job ended failed") && error.contains("the map wasn't"), "{error}");
    assert_eq!(server.applied().len(), 1);
    assert!(s.notices.iter().any(|n| n.text.contains("(A077)")), "the map's sharing changed all the same");
    assert!(!s.notices.iter().any(|n| n.text.contains("(A059)")), "the layer is still on the GeoLens map");

    // A map that couldn't be lowered says why, before the datasets it kept shared.
    let (server, _d, mut s, c) = shared_map("map-private-busy", true);
    server.behaviour.lock().unwrap().lowering_fails = true;
    let error = publish_map(&mut s, &c, json!({"sharing": "private"})).unwrap_err();
    assert!(error.starts_with("Nothing was published. the map "), "{error}");
    let (why, datasets) = (error.find("a synthetic refusal to lower the map (A099)"), error.find("used in shared maps (A056)"));
    assert!(why.is_some() && why < datasets, "{error}");
    assert!(!error.contains("A052"), "{error}");
    assert_eq!(levels(&server), ["internal"; 3]);

    // The same refusal said of a dry run says nothing about the publish.
    server.behaviour.lock().unwrap().says_dry_run = true;
    let error = publish_map(&mut s, &c, json!({"sharing": "private"})).unwrap_err();
    assert!(error.starts_with("(publish.unconfirmed)") && !error.contains("Nothing was published"), "{error}");
}

/// Only the datasets' sharing changes, so the first request writes the map; then their jobs can't
/// be read, or are said to have failed.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_written_by_a_publish_that_then_stops_is_recorded_as_written() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    const MAP_ID: &str = "00000000-0000-4000-9000-0000000000aa";
    for (name, says) in [("unread", "couldn't be read"), ("failed", "import job ended failed")] {
        let server = GeoLens::new();
        let d = dir(&format!("map-written-stop-{name}"));
        let (mut s, c) = map_session(&server, &d);
        publish_map(&mut s, &c, json!({})).unwrap();
        s.run("layer.remove", &json!({"layer": "outros"})).unwrap();
        analyze_map(&mut s, &c);
        {
            let mut b = server.behaviour.lock().unwrap();
            (b.unchanged, b.styling_kept, b.map_id) = (true, true, Some(MAP_ID));
            (b.status_fails, b.job_fails) = (name == "unread", name == "failed");
        }
        s.notices.clear();
        server.forget();
        let error = publish_map(&mut s, &c, json!({"sharing": "internal", "accept": ["A057", "A059"]})).unwrap_err();
        assert!(error.contains(says) && error.contains("The map was published. Publish again to finish"), "{name}: {error}");
        assert_eq!(server.applied().len(), 1, "{name}");
        let r = map_remote(&s);
        assert_eq!(r.dataset_id.as_deref(), Some(MAP_ID), "{name}");
        let shown: Vec<(&str, bool)> = r.datasets.iter().map(|d| (d.layer.as_str(), d.shown)).collect();
        assert!(shown.contains(&("pontos", true)) && shown.contains(&("outros", false)), "{name}: {shown:?}");
        for code in ["(A059)", "GeoLens kept the styling"] {
            assert!(s.notices.iter().any(|n| n.text.contains(code)), "{name}: {code} in {:?}", s.notices);
        }
        assert!(!s.notices.iter().any(|n| n.text.contains("Published the map")), "{name}: it ends with the error");
        // The next Analyze doesn't list the layer again.
        let next = analyze_map(&mut s, &c);
        assert!(!next.to_string().contains("A059"), "{name}: {next}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_server_that_doesnt_lower_maps_first_refuses_to_make_their_datasets_private() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let (server, _d, mut s, c) = shared_map("map-private-refused", false);
    let error = publish_map(&mut s, &c, json!({"sharing": "private"})).unwrap_err();
    assert!(error.contains("Nothing was published") && error.contains("used in shared maps (A056)"), "{error}");
    assert!(server.applied().is_empty(), "the dry run refuses it");
    assert_eq!(levels(&server), ["internal"; 3]);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_written_with_its_datasets_isnt_sent_again() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-one-apply");
    let (mut s, c) = map_session(&server, &d);
    let made = publish_map(&mut s, &c, json!({})).unwrap();
    server.behaviour.lock().unwrap().unchanged = true;
    server.forget();
    let done = publish_map(&mut s, &c, json!({})).unwrap();
    assert_eq!(server.applied().len(), 1, "one request writes both");
    assert_eq!((&done["status"], &done["mapId"]), (&json!("updated"), &made["mapId"]), "{done}");
    assert!(done["datasets"].as_array().unwrap().iter().all(|r| r["status"] == "unchanged"), "{done}");
    assert_eq!(map_remote(&s).dataset_id.as_deref(), made["mapId"].as_str());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_is_sent_again_only_when_it_waits_for_its_datasets() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-waits");
    let (mut s, c) = map_session(&server, &d);
    publish_map(&mut s, &c, json!({})).unwrap();
    s.run("layer.remove", &json!({"layer": "outros"})).unwrap();
    analyze_map(&mut s, &c);
    server.forget();
    let done = publish_map(&mut s, &c, json!({"accept": ["A059"]})).unwrap();
    assert_eq!(server.applied().len(), 2);
    let codes: Vec<&str> = done["messages"].as_array().unwrap().iter().filter_map(|m| m["code"].as_str()).collect();
    assert_eq!(codes, ["A059"], "said by both answers, once here, and not that the map waited");

    // Refused for another reason, it isn't sent again: the datasets' result is still recorded.
    server.behaviour.lock().unwrap().refuse_title = Some(Box::leak(s.map().name.clone().into_boxed_str()));
    server.forget();
    let error = publish_map(&mut s, &c, json!({})).unwrap_err();
    assert!(error.contains("a synthetic map refusal (A099)") && error.contains("The datasets were sent and the map wasn't"), "{error}");
    assert_eq!(server.applied().len(), 1);
    assert!(map_remote(&s).datasets.iter().all(|d| d.sent));

    // Also when a dataset stops the publish too.
    server.behaviour.lock().unwrap().job_fails = true;
    let error = publish_map(&mut s, &c, json!({})).unwrap_err();
    assert!(error.contains("a synthetic map refusal (A099)") && error.contains("import job ended failed"), "{error}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_publish_cancelled_after_an_import_that_isnt_known_says_so_first() {
    use crate::analysis::control::Control;
    use crate::cmd::exports::{export_land, export_start};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-cancel-unknown");
    let (mut s, c) = map_session(&server, &d);
    for (unread, ended) in [(false, "(import not confirmed)"), (true, "(import not known)")] {
        server.behaviour.lock().unwrap().status_fails = unread;
        // Cancelled at each check in turn, until one falls after that import was asked about.
        let error = (1..=512).find_map(|n| {
            *server.state.lock().unwrap() = State { statuses: vec!["not_found"], ..State::default() };
            for i in s.project.shared.iter_mut().filter_map(|i| i.remote.as_mut()) {
                i.project.clear();
                i.datasets.iter_mut().for_each(|d| (d.sent, d.id) = (false, None));
            }
            let run = export_start(&mut s, "share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
            let started = run.started();
            let done = run.run(&Control::cancelled_at_look(n));
            export_land(&mut s, started, done).err().filter(|e| e.contains("was cancelled after") && e.contains(ended))
        });
        let error = error.unwrap_or_else(|| panic!("no Cancel fell after an import that ended {ended}"));
        assert!(error.starts_with("(publish.unconfirmed) "), "{error}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_publish_cancelled_at_any_check_publishes_nothing_or_says_what_was_sent() {
    use crate::analysis::control::Control;
    use crate::cmd::exports::{export_land, export_start};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let before = scratch_folders();
    let server = GeoLens::new();
    let d = dir("map-cancel");
    let (mut s, c) = map_session(&server, &d);
    let (mut nothing, mut checked, mut partly) = (false, false, false);
    for n in 1..=512 {
        server.forget();
        // Each run is a first publish.
        *server.state.lock().unwrap() = State::default();
        for i in s.project.shared.iter_mut().filter_map(|i| i.remote.as_mut()) {
            i.project.clear();
            i.datasets.iter_mut().for_each(|d| (d.sent, d.id) = (false, None));
        }
        let control = Control::cancelled_at_look(n);
        let run = export_start(&mut s, "share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
        let started = run.started();
        let done = run.run(&control);
        let result = export_land(&mut s, started, done);
        let applied = server.applied();
        let r = map_remote(&s);
        match result {
            Err(e) if applied.is_empty() => {
                assert!(r.project.is_empty(), "check {n}: {e}");
                nothing = true;
                checked |= server.paths().iter().any(|p| p.ends_with("/manifest/apply"));
            }
            Err(e) => {
                assert!(
                    e.contains("cancelled after its datasets were sent. Sent: ") || e.contains("(publish.unconfirmed)"),
                    "check {n}: {e}"
                );
                assert!(!r.project.is_empty() && r.datasets.iter().all(|d| d.sent), "check {n}: {r:?}");
                partly = true;
            }
            Ok(_) => {
                assert!(nothing && partly, "Cancel fell before and after the datasets: {nothing} {partly}");
                assert!(checked, "a Cancel after the server's check still sends nothing");
                assert_eq!(scratch_folders(), before, "a temporary file is left");
                return;
            }
        }
    }
    panic!("the publish never got to its end");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_maps_item_belongs_to_one_map_through_copies_deletion_and_undo() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-copy");
    let (mut s, c) = map_session(&server, &d);
    let first = publish_map(&mut s, &c, json!({})).unwrap();
    let name = s.map().name.clone();
    let item = map_items(&s)[0].id;
    let bound = |s: &Session| map_items(s).into_iter().find(|i| i.id == item).unwrap().remote.unwrap().map;
    // A copy publishes as a new map, leaving the first map's item as it was.
    s.run("map.duplicate", &json!({"name": "Copy"})).unwrap();
    s.run("map.activate", &json!({"name": "Copy"})).unwrap();
    assert!(publish_map(&mut s, &c, json!({})).unwrap_err().contains("share.analyzeGeoLens"));
    let error = s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap", "item": item})).unwrap_err();
    assert!(error.contains(&format!("shared item {item} is the map {name}'s")), "{error}");
    analyze_map(&mut s, &c);
    let copy = publish_map(&mut s, &c, json!({})).unwrap();
    assert_eq!(copy["status"], "created", "{copy}");
    assert_ne!(copy["mapId"], first["mapId"]);
    assert_eq!(bound(&s), name);

    // Deleted, the first map leaves its item to no map, and Undo gives it back.
    s.run("map.remove", &json!({"name": name})).unwrap();
    assert_eq!(bound(&s), "");
    assert!(s.undo());
    assert_eq!(bound(&s), name);
    assert!(s.redo());
    assert_eq!(bound(&s), "");
    // The copy given its name isn't it.
    s.run("map.rename", &json!({"name": name})).unwrap();
    assert_eq!((s.map().name.as_str(), bound(&s).as_str()), (name.as_str(), ""));
    s.run("project.save", &json!({})).unwrap();
    let again = publish_map(&mut s, &c, json!({})).unwrap();
    assert_eq!(again["mapId"], copy["mapId"], "the copy goes on updating its own map: {again}");

    // A new map of that name makes a map of its own, unless it is given the item.
    s.run("map.rename", &json!({"name": "Copy"})).unwrap();
    s.run("map.new", &json!({"name": name})).unwrap();
    s.run("map.activate", &json!({"name": name})).unwrap();
    add_layer(&mut s, &d, "novos", LINES);
    s.notices.clear();
    let analyzed = s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    assert_ne!(analyzed["item"], item, "{analyzed}");
    assert!(s.notices.iter().any(|n| n.text.contains(&format!("Shared item {item} is of a map with this name that was deleted"))));
    s.run("project.save", &json!({})).unwrap();
    server.forget();
    let error = publish_map(&mut s, &c, json!({"item": item})).unwrap_err();
    assert!(error.contains("since deleted") && server.asked().is_empty(), "{error}");
    // Taken for this map, it takes the old map's layers off, which is listed and asked.
    let taken = s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap", "item": item})).unwrap();
    assert_eq!(taken["removedLayers"].as_array().unwrap().len(), 2, "{taken}");
    s.run("project.save", &json!({})).unwrap();
    // Two items of one map: the publish names one.
    let error = publish_map(&mut s, &c, json!({})).unwrap_err();
    assert!(error.contains("which GeoLens map") && error.contains("name the item"), "{error}");
    let error = publish_map(&mut s, &c, json!({"item": item})).unwrap_err();
    assert!(error.contains("layers 'outros' and 'pontos' are no longer in the map") && error.contains("(A059)"), "{error}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_published_as_new_shares_no_key_with_the_earlier_one() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-as-new");
    let (mut s, c) = session(&server, &d);
    // Its layer has a dataset of its own on the server, which the first map updates.
    s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("m.rgis")})).unwrap();
    s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
    analyze_map(&mut s, &c);
    publish_map(&mut s, &c, json!({})).unwrap();
    assert_eq!(server.state.lock().unwrap().datasets.len(), 1);
    let new = s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap", "asNew": true})).unwrap();
    assert_eq!(new["earlierItem"], map_items(&s)[0].id);
    s.run("project.save", &json!({})).unwrap();
    let done = publish_map(&mut s, &c, json!({"item": new["item"]})).unwrap();
    assert_eq!(done["status"], "created", "{done}");
    assert!(done["datasets"].as_array().unwrap().iter().all(|d| d["status"] == "created"), "{done}");
    let st = server.state.lock().unwrap();
    assert_eq!((st.datasets.len(), st.maps.len()), (2, 2));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_updates_the_dataset_its_layer_was_published_to_on_its_own() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-own-dataset");
    let (mut s, c) = session(&server, &d);
    s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("m.rgis")})).unwrap();
    let alone = s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
    let analyzed = analyze_map(&mut s, &c);
    assert_eq!(analyzed["layers"][0]["action"], "update", "{analyzed}");
    let done = publish_map(&mut s, &c, json!({})).unwrap();
    assert_eq!(done["datasets"][0]["datasetId"], alone["datasetId"], "{done}");
    assert_eq!(server.state.lock().unwrap().datasets.len(), 1);
    // The layer's own rule holds: a dataset another project published is updated when told.
    let layer = s.project.shared.iter_mut().find(|i| i.kind == "geolens").unwrap();
    layer.remote.as_mut().unwrap().project = "/elsewhere/other.rgis".into();
    let error = publish_map(&mut s, &c, json!({})).unwrap_err();
    assert!(error.starts_with("(publish.update)") && error.contains("/elsewhere/other.rgis"), "{error}");
    publish_map(&mut s, &c, json!({"update": true})).unwrap();
}

/// Analyzes layer pontos on its own, with `more` parameters, and saves the project.
#[cfg(not(target_arch = "wasm32"))]
fn analyze_pontos(s: &mut Session, c: &Value, more: Value) -> Result<Value, String> {
    let mut p = json!({"connection": c, "layer": "pontos"});
    p.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    let analyzed = s.run("share.analyzeGeoLens", &p)?;
    s.run("project.save", &json!({})).unwrap();
    Ok(analyzed)
}

/// The key map item `at` recorded for layer pontos.
#[cfg(not(target_arch = "wasm32"))]
fn pontos_key(s: &Session, at: usize) -> String {
    map_items(s)[at].remote.as_ref().unwrap().datasets.iter().find(|d| d.layer == "pontos").unwrap().key.clone()
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_layer_published_after_its_map_updates_the_maps_dataset() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-then-layer");
    let (mut s, c) = map_session(&server, &d);
    let map = publish_map(&mut s, &c, json!({"sharing": "internal", "accept": ["A057"]})).unwrap();
    let sent = map["datasets"].as_array().unwrap().iter().find(|r| r["layer"] == "pontos").unwrap().clone();
    let analyzed = analyze_pontos(&mut s, &c, json!({})).unwrap();
    assert_eq!(analyzed["datasetKey"], sent["datasetKey"], "{analyzed}");
    assert!(s.notices.iter().any(|n| n.text.contains("pontos has a dataset on this server from the map")));
    // It is an update from the first: the server's warning of edited data stops it, and the answer
    // names the dataset the map shows.
    server.behaviour.lock().unwrap().warnings = vec!["A053"];
    let error = s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap_err();
    assert!(error.contains("(A053)"), "{error}");
    server.behaviour.lock().unwrap().warnings.clear();
    server.forget();
    let done = s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap();
    assert_eq!((&done["datasetId"], &done["status"]), (&sent["datasetId"], &json!("updated")), "{done}");
    for body in server.applied() {
        let entry = &body["datasets"][0];
        assert!(entry.get("visibility").is_none() && entry.get("groups").is_none(), "its sharing stays: {entry}");
    }
    // The map goes on with the same dataset, and nothing is sent twice.
    analyze_map(&mut s, &c);
    publish_map(&mut s, &c, json!({})).unwrap();
    assert_eq!(server.state.lock().unwrap().datasets.len(), 2);
    // Its item taken out, the map's gives the key again. A dataset another project's map sent is
    // updated only when told.
    let id = done["item"].clone();
    s.run("share.removeItem", &json!({"item": id})).unwrap();
    let i = s.project.shared.iter_mut().find(|i| i.kind == "geolensMap").unwrap();
    i.remote.as_mut().unwrap().project = "/elsewhere/other.rgis".into();
    let analyzed = analyze_pontos(&mut s, &c, json!({})).unwrap();
    assert_eq!((&analyzed["datasetKey"], &analyzed["otherProject"]), (&sent["datasetKey"], &json!("/elsewhere/other.rgis")));
    let error = s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap_err();
    assert!(error.starts_with("(publish.update)"), "{error}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_layer_takes_its_maps_dataset_only_when_it_is_that_layers_on_that_server() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-not-its-dataset");
    let (mut s, c) = map_session(&server, &d);
    let maps_key = pontos_key(&s, 0);
    let saved = map_remote(&s).datasets.iter().find(|d| d.layer == "pontos").unwrap().reads.clone();
    assert_eq!(saved, "Point:pontos.geojson", "a saved project has it, so it can't change");
    let mut key_with = |change: &dyn Fn(&mut Session), more: Value| {
        let before = s.project.shared.clone();
        change(&mut s);
        let key = analyze_pontos(&mut s, &c, more).unwrap()["datasetKey"].clone();
        s.project.shared = before;
        key
    };
    fn recorded(s: &mut Session) -> &mut RemoteItem {
        s.project.shared.iter_mut().find(|i| i.kind == "geolensMap").unwrap().remote.as_mut().unwrap()
    }
    assert_eq!(key_with(&|_| {}, json!({})), json!(maps_key));
    assert_ne!(key_with(&|_| {}, json!({"asNew": true})), json!(maps_key), "as new");
    assert_ne!(key_with(&|s| recorded(s).server = "https://other.example.org/api".into(), json!({})), json!(maps_key), "another server");
    assert_ne!(key_with(&|s| recorded(s).map = "Another".into(), json!({})), json!(maps_key), "another map");
    let reads = |s: &mut Session| recorded(s).datasets.iter_mut().for_each(|d| d.reads = "Point:other.geojson".into());
    assert_ne!(key_with(&reads, json!({})), json!(maps_key), "another file");
    // Another layer's item has the key.
    let taken = |s: &mut Session| {
        let mut i = item(90, true);
        (i.source, i.name) = ("outros".into(), "outros".into());
        let r = i.remote.as_mut().unwrap();
        (r.server, r.dataset_key) = (recorded(s).server.clone(), pontos_key(s, 0));
        s.project.shared.push(i);
    };
    assert_ne!(key_with(&taken, json!({})), json!(maps_key), "taken");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_layer_two_maps_have_datasets_for_is_published_to_the_one_named() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("two-maps-one-layer");
    let (mut s, c) = map_session(&server, &d);
    publish_map(&mut s, &c, json!({})).unwrap();
    let new = s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap", "asNew": true})).unwrap();
    s.run("project.save", &json!({})).unwrap();
    publish_map(&mut s, &c, json!({"item": new["item"]})).unwrap();
    let ids: Vec<u32> = map_items(&s).iter().map(|i| i.id).collect();
    let error = analyze_pontos(&mut s, &c, json!({})).unwrap_err();
    assert!(error.starts_with(crate::cmd::geolens::SEVERAL_DATASETS), "{error}");
    assert!(ids.iter().all(|id| error.contains(&format!("{id} ("))) && error.contains("asNew"), "{error}");
    let keys = [pontos_key(&s, 0), pontos_key(&s, 1)];
    assert_ne!(keys[0], keys[1]);
    let before = s.project.shared.clone();
    let fresh = analyze_pontos(&mut s, &c, json!({"asNew": true})).unwrap();
    assert!(keys.iter().all(|k| fresh["datasetKey"] != json!(k)), "{fresh}");
    s.project.shared = before;
    let analyzed = analyze_pontos(&mut s, &c, json!({"item": ids[0]})).unwrap();
    assert_eq!(analyzed["datasetKey"], json!(keys[0]));
    // The publish takes the layer's own item, which it has now, and not the map's.
    let error = s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos", "item": ids[0]})).unwrap_err();
    assert!(error.contains("is a map's"), "{error}");
    let error = analyze_pontos(&mut s, &c, json!({"item": ids[1]})).unwrap_err();
    assert!(error.contains("has its own"), "{error}");
    let done = s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap();
    assert_eq!(done["status"], "updated", "{done}");
    assert_eq!(server.state.lock().unwrap().datasets.len(), 4);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_sent_by_a_copy_of_the_project_is_updated_only_when_told() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-project-copy");
    let (mut s, c) = map_session(&server, &d);
    // The file as saved before the first publish, opened after it.
    let copy = d.0.join("copy.rgis");
    std::fs::copy(d.0.join("m.rgis"), &copy).unwrap();
    publish_map(&mut s, &c, json!({})).unwrap();
    s.run("project.save", &json!({})).unwrap();
    s.run("project.open", &json!({"path": copy})).unwrap();
    server.forget();
    let error = publish_map(&mut s, &c, json!({})).unwrap_err();
    assert!(error.starts_with("(publish.update)") && error.contains("the map itself"), "{error}");
    assert!(server.applied().is_empty());
    publish_map(&mut s, &c, json!({"update": true})).unwrap();
    assert_eq!(server.state.lock().unwrap().maps.len(), 1);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_layer_that_takes_an_earlier_layers_id_isnt_sent_to_its_dataset() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-reused-id");
    let (mut s, c) = map_session(&server, &d);
    add_layer(&mut s, &d, "x", POINTS);
    analyze_map(&mut s, &c);
    publish_map(&mut s, &c, json!({})).unwrap();
    let x_id = s.map().layers.iter().find(|l| l.name == "x").unwrap().id;
    let x_key = map_remote(&s).datasets.iter().find(|d| d.layer == "x").unwrap().key.clone();
    while s.map().layers.iter().any(|l| l.name == "x") {
        assert!(s.undo());
    }
    add_layer(&mut s, &d, "y", LINES);
    let y_id = s.map().layers.iter().find(|l| l.name == "y").unwrap().id;
    assert_ne!(y_id, x_id, "Undo gave the id back");
    // A project saved before ids were kept may hold one given twice: the publish tells them apart.
    s.project.map_mut().layer_mut(y_id).unwrap().id = x_id;
    analyze_map(&mut s, &c);
    let done = publish_map(&mut s, &c, json!({"accept": ["A059"]})).unwrap();
    let y_key = done["datasets"].as_array().unwrap().iter().find(|r| r["layer"] == "y").unwrap()["datasetKey"].clone();
    assert_ne!(y_key, json!(x_key), "y isn't sent to x's dataset");
    let keys: Vec<Value> =
        server.applied().last().unwrap()["maps"][0]["layers"].as_array().unwrap().iter().map(|l| l["key"].clone()).collect();
    assert!(!keys.contains(&json!(format!("layer-{x_id}"))), "y isn't x's map layer either: {keys:?}");
    // A rename is the same layer: it keeps its dataset, and Analyze says what it was sent as.
    s.run("layer.rename", &json!({"layer": "y", "name": "y renamed"})).unwrap();
    let analyzed = analyze_map(&mut s, &c);
    let row = analyzed["layers"].as_array().unwrap().iter().find(|l| l["name"] == "y renamed").unwrap();
    assert_eq!((&row["datasetKey"], &row["lastSentAs"], &row["action"]), (&y_key, &json!("y"), &json!("update")), "{row}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_failed_command_that_published_a_map_doesnt_give_its_layers_id_again() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-rollback-id");
    let (mut s, c) = map_session(&server, &d);
    let mut x_id = 0;
    let failed = s.guarded("Task", true, |s| {
        add_layer(s, &d, "x", POINTS);
        x_id = s.map().layer_by_name("x").unwrap().id;
        analyze_map(s, &c);
        publish_map(s, &c, json!({}))?;
        Err("a later step failed".into())
    });
    assert_eq!(failed.unwrap_err(), "a later step failed");
    assert!(s.map().layer_by_name("x").is_none());
    let x_key = map_remote(&s).datasets.iter().find(|d| d.layer == "x").unwrap().key.clone();
    // Another file of the same name and kind of features.
    std::fs::create_dir_all(d.0.join("other")).unwrap();
    add_layer(&mut s, &d, "other/x", POINTS);
    assert_ne!(s.map().layer_by_name("x").unwrap().id, x_id, "the id is x's on the server");
    analyze_map(&mut s, &c);
    let keys: Vec<(String, String)> = map_remote(&s).datasets.iter().map(|d| (d.layer.clone(), d.key.clone())).collect();
    assert_eq!(keys.iter().filter(|(layer, _)| layer == "x").count(), 2, "{keys:?}");
    assert_eq!(keys.iter().filter(|(_, key)| *key == x_key).count(), 1, "{keys:?}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_published_map_that_was_removed_and_comes_back_doesnt_give_its_layers_id_again() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for fails in [true, false] {
        let server = GeoLens::new();
        let d = dir(&format!("map-removed-id-{fails}"));
        let (mut s, c) = map_session(&server, &d);
        s.run("map.new", &json!({"name": "Other"})).unwrap();
        s.run("map.activate", &json!({"name": "Map"})).unwrap();
        analyze_map(&mut s, &c);
        let mut x_id = 0;
        let ran = s.guarded("Task", true, |s| {
            add_layer(s, &d, "x", POINTS);
            x_id = s.map().layer_by_name("x").unwrap().id;
            analyze_map(s, &c);
            publish_map(s, &c, json!({}))?;
            s.run("map.remove", &json!({"name": "Map"}))?;
            if fails { Err("a later step failed".into()) } else { Ok(Value::Null) }
        });
        assert_eq!(ran.is_err(), fails, "{ran:?}");
        if !fails {
            s.run("edit.undo", &Value::Null).unwrap();
        }
        s.run("map.activate", &json!({"name": "Map"})).unwrap();
        assert!(s.map().layer_by_name("x").is_none());
        let x_key = map_remote(&s).datasets.iter().find(|d| d.layer == "x").unwrap().key.clone();
        // Another file of the same name and kind of features.
        std::fs::create_dir_all(d.0.join("other")).unwrap();
        add_layer(&mut s, &d, "other/x", POINTS);
        assert_ne!(s.map().layer_by_name("x").unwrap().id, x_id, "the id is x's on the server");
        analyze_map(&mut s, &c);
        let keys: Vec<_> = map_remote(&s).datasets.iter().filter(|d| d.layer == "x").map(|d| d.key.clone()).collect();
        assert!(keys.len() == 2 && keys.iter().filter(|k| **k == x_key).count() == 1, "{keys:?}");
    }
}

/// As above, with the map's first Analyze in the step that also removes it: its item then belongs
/// to no map, and can be named for this one.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_first_analyzed_and_removed_in_one_step_doesnt_give_its_layers_id_again() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for fails in [true, false] {
        let server = GeoLens::new();
        let d = dir(&format!("map-first-removed-{fails}"));
        let (mut s, c) = map_session(&server, &d);
        s.run("map.new", &json!({"name": "Other"})).unwrap();
        s.run("map.activate", &json!({"name": "Other"})).unwrap();
        let mut x_id = 0;
        let ran = s.guarded("Task", true, |s| {
            add_layer(s, &d, "x", POINTS);
            x_id = s.map().layer_by_name("x").unwrap().id;
            analyze_map(s, &c);
            publish_map(s, &c, json!({}))?;
            s.run("map.remove", &json!({"name": "Other"}))?;
            if fails { Err("a later step failed".into()) } else { Ok(Value::Null) }
        });
        assert_eq!(ran.is_err(), fails, "{ran:?}");
        if !fails {
            s.run("edit.undo", &Value::Null).unwrap();
        }
        s.run("map.activate", &json!({"name": "Other"})).unwrap();
        assert!(s.map().layer_by_name("x").is_none());
        let old = map_items(&s).into_iter().find(|i| i.source == "Other").unwrap();
        let remote = old.remote.as_ref().unwrap();
        assert_eq!(remote.map, "");
        let x_key = remote.datasets.iter().find(|d| d.layer == "x").unwrap().key.clone();
        std::fs::create_dir_all(d.0.join("other")).unwrap();
        add_layer(&mut s, &d, "other/x", POINTS);
        assert_ne!(s.map().layer_by_name("x").unwrap().id, x_id, "the id is x's on the server");
        let named = s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap", "item": old.id})).unwrap();
        assert_eq!(named["item"], old.id);
        let x = named["layers"].as_array().unwrap().iter().find(|l| l["name"] == "x").unwrap();
        assert!(x["datasetKey"].is_string() && x["datasetKey"] != x_key.as_str(), "{x}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_layer_read_from_the_same_server_is_shown_from_there_and_not_uploaded() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-same-server");
    let (mut s, c) = map_session(&server, &d);
    let id = "3F6C1F62-8d1e-4c5a-9a43-2f6f0b3c7d11";
    let api = server.api.clone();
    s.project.map_mut().layers.iter_mut().find(|l| l.name == "outros").unwrap().dataset.source =
        Some(format!("{api}/collections/{id}/items?limit=1000"));
    let analyzed = analyze_map(&mut s, &c);
    let row = analyzed["layers"].as_array().unwrap().iter().find(|l| l["name"] == "outros").unwrap();
    assert_eq!((&row["shows"], &row["datasetId"]), (&json!("dataset"), &json!(id.to_ascii_lowercase())), "{row}");
    server.forget();
    publish_map(&mut s, &c, json!({})).unwrap();
    assert_eq!(server.paths().iter().filter(|p| p.ends_with("/ingest/upload")).count(), 1);
    let layers = server.applied()[1]["maps"][0]["layers"].clone();
    let outros = layers.as_array().unwrap().iter().find(|l| l["display_name"] == "outros").unwrap();
    assert_eq!((&outros["dataset_id"], outros.get("dataset_key")), (&json!(id.to_ascii_lowercase()), None));
    // Off the map, Analyze lists it as a layer the republish removes.
    s.run("layer.remove", &json!({"layer": "outros"})).unwrap();
    assert_eq!(analyze_map(&mut s, &c)["removedLayers"][0]["name"], "outros");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_project_with_a_published_map_requires_a_reader_that_keeps_its_datasets() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-requires");
    let (mut s, c) = session(&server, &d);
    let project = d.0.join("m.rgis");
    let requires = |s: &mut Session| -> bool {
        s.run("project.save", &json!({"path": project})).unwrap();
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&project).unwrap()).unwrap();
        saved["requires"].as_array().is_some_and(|r| r.iter().any(|r| r == "shared-item-map"))
    };
    s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    assert!(!requires(&mut s), "a layer's item alone doesn't");
    s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    assert!(requires(&mut s));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_hidden_layer_is_published_only_when_named_or_already_there() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-hidden");
    let (mut s, c) = map_session(&server, &d);
    // One hidden itself, one by its group, and one the server couldn't show anyway.
    add_layer(&mut s, &d, "secret", POINTS);
    add_layer(&mut s, &d, "drafts", LINES);
    s.run("group.add", &json!({"name": "internal", "layers": ["drafts"]})).unwrap();
    s.run("group.set", &json!({"group": "internal", "visible": false})).unwrap();
    s.run("layer.visibility", &json!({"layer": "secret", "visible": false})).unwrap();
    add_layer(&mut s, &d, "sketch", POINTS);
    let sketch = s.project.map_mut().layers.iter_mut().find(|l| l.name == "sketch").unwrap();
    (sketch.graphics, sketch.visible) = (true, false);
    let row = |v: &Value, name: &str| v["layers"].as_array().unwrap().iter().find(|l| l["name"] == name).unwrap().clone();
    let analyze = |s: &mut Session, more: Value| {
        let mut p = json!({"connection": c, "target": "webMap"});
        p.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let out = s.run("share.analyzeGeoLens", &p).unwrap();
        s.run("project.save", &json!({})).unwrap();
        out
    };
    let analyzed = analyze(&mut s, json!({}));
    for name in ["secret", "drafts"] {
        let r = row(&analyzed, name);
        assert_eq!((&r["visible"], &r["shows"], &r["why"]), (&json!(false), &json!("leftOut"), &json!("hidden")), "{r}");
    }
    assert!(
        s.notices
            .iter()
            .any(|n| n.text.contains("secret") && n.text.contains("drafts") && n.text.contains("hidden on the map and left out"))
    );
    // Nothing sent holds its name, its file's name or its group's.
    let sent =
        |server: &GeoLens| server.asked().iter().map(|a| format!("{} {}", a.path, String::from_utf8_lossy(&a.body))).collect::<String>();
    server.forget();
    let first = publish_map(&mut s, &c, json!({})).unwrap();
    assert_eq!(first["datasets"].as_array().unwrap().len(), 2, "{first}");
    let all = sent(&server);
    for name in ["secret", "drafts", "internal", "sketch"] {
        assert!(!all.contains(name), "{name} was sent");
    }

    // Named, one goes, and is hidden there too.
    let analyzed = analyze(&mut s, json!({"includeHidden": ["secret"]}));
    assert_eq!((&row(&analyzed, "secret")["action"], &row(&analyzed, "drafts")["shows"]), (&json!("create"), &json!("leftOut")));
    assert!(s.notices.iter().any(|n| n.text.contains("secret are hidden on the map, and their data is uploaded too")));
    server.forget();
    publish_map(&mut s, &c, json!({})).unwrap();
    let applied = server.applied();
    let layer = applied[1]["maps"][0]["layers"].as_array().unwrap().iter().find(|l| l["display_name"] == "secret").unwrap().clone();
    assert_eq!(layer["visible"], false);
    assert!(!sent(&server).contains("drafts"));

    // Published once, it stays without being named, as does a layer hidden after it was published.
    s.run("layer.visibility", &json!({"layer": "outros", "visible": false})).unwrap();
    let analyzed = analyze(&mut s, json!({}));
    for name in ["secret", "outros"] {
        assert_eq!(row(&analyzed, name)["action"], "update", "{analyzed}");
    }
    assert_eq!(analyzed["removedLayers"], json!([]));
    publish_map(&mut s, &c, json!({})).unwrap();

    // Published as new, the choice is made again.
    let new = analyze(&mut s, json!({"asNew": true}));
    assert_eq!((&row(&new, "secret")["shows"], &row(&new, "outros")["shows"]), (&json!("leftOut"), &json!("leftOut")));

    for (bad, says) in [(json!("secret"), "must be a list"), (json!(["nobody"]), "no layer"), (json!([999]), "no layer")] {
        let p = json!({"connection": c, "target": "webMap", "asNew": true, "includeHidden": bad});
        assert!(s.run("share.analyzeGeoLens", &p).unwrap_err().contains(says), "{bad}");
    }
    assert!(publish_map(&mut s, &c, json!({"includeHidden": ["drafts"]})).unwrap_err().contains("share.analyzeGeoLens's"));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_hidden_layer_from_the_server_stays_on_the_map_after_a_lost_reply() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-hidden-reference");
    let (mut s, c) = map_session(&server, &d);
    let id = "3f6c1f62-8d1e-4c5a-9a43-2f6f0b3c7d11";
    s.project.map_mut().layers.iter_mut().find(|l| l.name == "outros").unwrap().dataset.source =
        Some(format!("{}/collections/{id}/items", server.api));
    s.run("layer.visibility", &json!({"layer": "outros", "visible": false})).unwrap();
    let shows = |v: &Value| v["layers"].as_array().unwrap().iter().find(|l| l["name"] == "outros").unwrap()["shows"].clone();
    assert_eq!(shows(&analyze_map(&mut s, &c)), "leftOut");
    let p = json!({"connection": c, "target": "webMap", "includeHidden": ["outros"]});
    assert_eq!(shows(&s.run("share.analyzeGeoLens", &p).unwrap()), "dataset");
    s.run("project.save", &json!({})).unwrap();
    server.behaviour.lock().unwrap().fail = Some(("maps", 504));
    assert!(publish_map(&mut s, &c, json!({})).unwrap_err().starts_with("(publish.unconfirmed)"));
    server.behaviour.lock().unwrap().fail = None;
    // The server may show it now, so the next publish doesn't take it off unasked.
    assert_eq!(shows(&analyze_map(&mut s, &c)), "dataset");
    publish_map(&mut s, &c, json!({})).unwrap();
    assert_eq!(server.applied().last().unwrap()["maps"][0]["layers"].as_array().unwrap().len(), 2);
}

/// Analyze keeps the keys before anything is published, so the project holds an item for a map
/// that isn't on the server yet.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_analyzed_map_isnt_listed_as_published() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-analyzed-only");
    let (mut s, c) = map_session(&server, &d);
    let published = |s: &mut Session| s.run("share.jobs", &json!({})).unwrap()["items"][0]["published"].clone();
    s.run("project.save", &json!({})).unwrap();
    add_layer(&mut s, &d, "novos", POINTS);
    s.run("project.save", &json!({})).unwrap();
    assert!(!s.dirty());
    s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    // Its keys are there to save, and a publish waits for that.
    assert!(s.dirty());
    assert!(publish_map(&mut s, &c, json!({})).unwrap_err().contains("save the project first"));
    assert_eq!(published(&mut s), false);
    assert!(!map_items(&s)[0].published());
    s.run("project.save", &json!({})).unwrap();
    publish_map(&mut s, &c, json!({})).unwrap();
    assert_eq!(published(&mut s), true);
}

/// The rows of `analyzed` as `name shows action`.
#[cfg(not(target_arch = "wasm32"))]
fn rows_of(analyzed: &Value) -> Vec<String> {
    let text = |v: &Value| v.as_str().unwrap_or("-").to_string();
    analyzed["layers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| format!("{} {} {}", text(&l["name"]), text(&l["shows"]), text(&l["action"])))
        .collect()
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_maps_item_holds_no_token_of_a_layers_address_and_keeps_its_key_when_it_changes() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-address-token");
    let (mut s, c) = session(&server, &d);
    let path = d.0.join("m.rgis");
    let at = |s: &mut Session, address: &str| s.project.map_mut().layers[0].dataset.source = Some(address.into());
    at(&mut s, "https://ana:SEKRET0@data.example.org/files/pontos.geojson?token=SEKRET1&f=json#SEKRET2");
    let first = s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    s.run("project.save", &json!({"path": path})).unwrap();
    let done = publish_map(&mut s, &c, json!({})).unwrap();
    s.run("project.save", &json!({})).unwrap();
    let jobs = s.run("share.jobs", &json!({})).unwrap();
    let notices: String = s.notices.iter().map(|n| n.text.clone()).collect();
    let sent: String = server.applied().iter().map(Value::to_string).collect();
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(saved.contains("\"reads\""));
    for (what, text) in
        [("file", saved), ("jobs", jobs.to_string()), ("answers", format!("{first}{done}")), ("notices", notices), ("manifest", sent)]
    {
        assert!(!text.contains("SEKRET"), "{what}: {text}");
    }
    assert_eq!(map_remote(&s).datasets[0].reads, "Point:pontos.geojson");
    // As a later session has the address, and with another token.
    for address in ["https://data.example.org/files/pontos.geojson?f=json", "https://data.example.org/files/pontos.geojson?token=NEW"] {
        at(&mut s, address);
        publish_map(&mut s, &c, json!({})).unwrap();
        assert_eq!(analyze_map(&mut s, &c)["layers"][0]["datasetKey"], first["layers"][0]["datasetKey"], "{address}");
    }
    assert_eq!(server.state.lock().unwrap().datasets.len(), 1);
    // A database's, and one without a path, whose login follows the last slash.
    for address in ["PG:host=db.example.org user=ana password=SEKRET0 dbname=city", "ftp://ana:SEKRET0@data.example.org"] {
        at(&mut s, address);
        analyze_map(&mut s, &c);
        assert!(!format!("{:?}", map_remote(&s)).contains("SEKRET"), "{:?}", map_remote(&s));
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_partial_publish_from_a_copy_keeps_the_refused_datasets_project() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("copy-partial");
    let (mut s, c) = map_session(&server, &d);
    let copy = d.0.join("copy.rgis");
    publish_map(&mut s, &c, json!({})).unwrap();
    let key = pontos_key(&s, 0);
    s.run("project.save", &json!({"path": copy})).unwrap();
    server.behaviour.lock().unwrap().refuse_title = Some("pontos");
    let error = publish_map(&mut s, &c, json!({"update": true})).unwrap_err();
    assert!(error.contains("pontos: ") && error.contains("outros (updated)"), "{error}");
    server.behaviour.lock().unwrap().refuse_title = None;
    s.run("project.save", &json!({})).unwrap();
    s.run("project.open", &json!({"path": copy})).unwrap();
    analyze_map(&mut s, &c);
    assert_eq!(pontos_key(&s, 0), key);
    server.forget();
    let error = publish_map(&mut s, &c, json!({})).unwrap_err();
    assert!(error.starts_with("(publish.update)") && error.contains("m.rgis"), "{error}");
    let analyzed = analyze_pontos(&mut s, &c, json!({})).unwrap();
    let layer = json!({"connection": c, "layer": "pontos"});
    let error = s.run("share.publishGeoLens", &layer).unwrap_err();
    assert!(error.starts_with("(publish.update)") && error.contains("m.rgis"), "{error}");
    assert_eq!(analyzed["otherProject"], d.0.join("m.rgis").display().to_string());
    assert!(server.applied().is_empty());
    s.run("project.save", &json!({"path": d.0.join("m.rgis")})).unwrap();
    let map = map_remote(&s);
    assert_eq!(s.run("share.publishGeoLens", &layer).unwrap()["status"], "updated");
    assert_eq!(map_remote(&s), map);

    // The copy now updates the dataset on its own. Once the layer's item is removed,
    // the map's record is all either project can consult.
    s.run("project.open", &json!({"path": copy})).unwrap();
    let done = s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos", "update": true})).unwrap();
    s.run("share.removeItem", &json!({"item": done["item"]})).unwrap();
    let original = d.0.join("m.rgis");
    s.run("project.save", &json!({})).unwrap();
    s.run("project.save", &json!({"path": original})).unwrap();
    s.run("project.open", &json!({"path": original})).unwrap();
    let analyzed = analyze_pontos(&mut s, &c, json!({})).unwrap();
    assert_eq!(analyzed["datasetKey"], key);
    server.forget();
    let error = s.run("share.publishGeoLens", &layer).unwrap_err();
    assert!(error.starts_with("(publish.update)") && error.contains("copy.rgis"), "{error}");
    assert_eq!(analyzed["otherProject"], copy.display().to_string());
    assert!(server.asked().is_empty());
    s.run("project.open", &json!({"path": copy})).unwrap();
    let analyzed = analyze_pontos(&mut s, &c, json!({})).unwrap();
    assert_eq!(analyzed["datasetKey"], key);
    assert!(analyzed["otherProject"].is_null());
    assert_eq!(s.run("share.publishGeoLens", &layer).unwrap()["status"], "updated");
    assert_eq!(server.state.lock().unwrap().datasets.len(), 2);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn undo_restores_the_publisher_of_each_dataset_after_a_map_or_layer_update() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for (map, refused) in [(false, false), (false, true), (true, false), (true, true)] {
        let server = GeoLens::new();
        let d = dir("undo-map-update");
        let (mut s, c) = map_session(&server, &d);
        let original = d.0.join("m.rgis");
        let copy = d.0.join("copy.rgis");
        publish_map(&mut s, &c, json!({})).unwrap();
        let own = analyze_pontos(&mut s, &c, json!({})).unwrap();
        let mut elsewhere = item(90, true);
        elsewhere.remote.as_mut().unwrap().dataset_key = pontos_key(&s, 0);
        s.project.shared.push(elsewhere.clone());
        s.run("project.save", &json!({"path": copy})).unwrap();
        s.run("share.removeItem", &json!({"item": own["item"]})).unwrap();
        let replacement = if map {
            None
        } else {
            let next = analyze_pontos(&mut s, &c, json!({})).unwrap();
            assert_ne!(next["item"], own["item"]);
            assert_eq!(next["datasetKey"], own["datasetKey"]);
            Some(next["item"].clone())
        };
        server.behaviour.lock().unwrap().refuse_title = refused.then_some("pontos");
        let result = if map {
            publish_map(&mut s, &c, json!({"update": true}))
        } else {
            s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos", "update": true}))
        };
        let (publisher, other) = if refused {
            let error = result.unwrap_err();
            assert!(error.contains("A099"), "{error}");
            assert!(!map || error.contains("outros (updated)"), "{error}");
            (&original, &copy)
        } else {
            result.unwrap();
            (&copy, &original)
        };
        server.behaviour.lock().unwrap().refuse_title = None;
        assert!(s.project.shared.contains(&elsewhere), "the same key on another server is a different dataset");
        let ids = |s: &Session| s.project.shared.iter().map(|i| i.id).collect::<Vec<_>>();
        let remaining = ids(&s);
        s.run("edit.undo", &Value::Null).unwrap();
        let restored = ids(&s);
        assert_eq!(restored.len(), remaining.len() + 1);
        s.run("edit.redo", &Value::Null).unwrap();
        assert_eq!(ids(&s), remaining, "Redo removes only the original item, even when others share its key");
        s.run("edit.undo", &Value::Null).unwrap();
        assert_eq!(ids(&s), restored);
        s.run("project.save", &json!({})).unwrap();
        s.run("project.save", &json!({"path": original})).unwrap();

        let layer = json!({"connection": c, "layer": "pontos", "item": own["item"]});
        s.run("project.open", &json!({"path": other})).unwrap();
        server.forget();
        let error = s.run("share.publishGeoLens", &layer).unwrap_err();
        assert!(error.starts_with("(publish.update)") && error.contains(&publisher.display().to_string()), "{error}");
        assert!(server.asked().is_empty());
        s.run("project.open", &json!({"path": publisher})).unwrap();
        let done = s.run("share.publishGeoLens", &layer).unwrap();
        assert_eq!(done["status"], "updated");
        assert_eq!(done["item"], own["item"]);
        if let Some(id) = replacement {
            // Both items are live now. Updating the original also changes the replacement's publisher.
            s.run("project.save", &json!({"path": other})).unwrap();
            let mut update = layer.clone();
            update["update"] = json!(true);
            s.run("share.publishGeoLens", &update).unwrap();
            s.run("project.save", &json!({"path": publisher})).unwrap();
            s.run("project.open", &json!({"path": publisher})).unwrap();
            server.forget();
            let error = s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos", "item": id})).unwrap_err();
            assert!(error.starts_with("(publish.update)") && error.contains(&other.display().to_string()), "{error}");
            assert!(server.asked().is_empty());
        }
        assert_eq!(server.state.lock().unwrap().datasets.len(), 2);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_copy_updates_a_dataset_the_server_has_only_when_told() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("copy-layer");
    let (mut s, c) = map_session(&server, &d);
    let copy = d.0.join("copy.rgis");
    std::fs::copy(d.0.join("m.rgis"), &copy).unwrap();
    publish_map(&mut s, &c, json!({"sharing": "public", "accept": ["A057"]})).unwrap();
    s.run("project.save", &json!({})).unwrap();
    // The copy, saved before the publish, knows nothing of it.
    s.run("project.open", &json!({"path": copy})).unwrap();
    analyze_pontos(&mut s, &c, json!({})).unwrap();
    server.forget();
    let error = s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap_err();
    assert!(error.starts_with("(publish.update)") && error.contains("already has the dataset pontos goes to"), "{error}");
    assert!(server.applied().is_empty());
    assert_eq!(server.paths().iter().filter(|p| p.ends_with("/cancel")).count(), 1, "its upload is cancelled");
    let done = s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos", "update": true})).unwrap();
    assert_eq!(done["status"], "updated");
    s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos"})).expect("published from here now");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_hidden_layer_published_only_on_its_own_joins_the_map_when_named() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-alone-hidden");
    let (mut s, c) = map_session(&server, &d);
    s.project.shared.clear();
    analyze_pontos(&mut s, &c, json!({})).unwrap();
    let alone = s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap();
    // Listed while it was shown, though not published with the map.
    assert!(rows_of(&analyze_map(&mut s, &c)).contains(&"pontos upload update".to_string()));
    s.run("layer.visibility", &json!({"layer": "pontos", "visible": false})).unwrap();
    assert!(rows_of(&analyze_map(&mut s, &c)).contains(&"pontos leftOut -".to_string()));
    publish_map(&mut s, &c, json!({"sharing": "public", "accept": ["A057"]})).unwrap();
    let level = |id: &Value| server.state.lock().unwrap().visibility.iter().find(|(i, _)| id == i.as_str()).map(|(_, l)| l.clone());
    assert_eq!(level(&alone["datasetId"]).as_deref(), Some("private"));
    let named = json!({"connection": c, "target": "webMap", "includeHidden": ["pontos"]});
    let named = s.run("share.analyzeGeoLens", &named).unwrap();
    assert!(rows_of(&named).contains(&"pontos upload update".to_string()), "{named}");
    s.run("project.save", &json!({})).unwrap();
    publish_map(&mut s, &c, json!({"accept": ["A056"]})).unwrap();
    assert!(rows_of(&analyze_map(&mut s, &c)).contains(&"pontos upload update".to_string()), "the map has it now");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_renamed_map_and_its_layers_keep_their_datasets() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-renamed-between");
    let (mut s, c) = session(&server, &d);
    s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("m.rgis")})).unwrap();
    s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
    s.run("map.rename", &json!({"name": "City"})).unwrap();
    assert_eq!(rows_of(&analyze_map(&mut s, &c)), ["pontos upload update"]);
    publish_map(&mut s, &c, json!({})).unwrap();
    s.run("map.rename", &json!({"name": "City 2"})).unwrap();
    s.run("project.save", &json!({})).unwrap();
    s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap();
    publish_map(&mut s, &c, json!({})).unwrap();
    assert_eq!(server.state.lock().unwrap().datasets.len(), 1);

    // Two items of the layer: the map asks which, and names both.
    let new = s.run("share.analyzeGeoLens", &json!({"connection": c, "asNew": true})).unwrap();
    s.project.shared.retain(|i| i.kind != "geolensMap");
    let first = geolens_items(&s)[0].id;
    let analyze = json!({"connection": c, "target": "webMap"});
    let error = s.run("share.analyzeGeoLens", &analyze).unwrap_err();
    assert!(error.contains("unclear") && error.contains(&format!("{first} (pontos), {} (pontos)", new["item"])), "{error}");
    // Not of a layer that is left out, and not of a map published as new.
    s.run("layer.visibility", &json!({"layer": "pontos", "visible": false})).unwrap();
    s.run("share.analyzeGeoLens", &analyze).unwrap();
    s.run("layer.visibility", &json!({"layer": "pontos", "visible": true})).unwrap();
    s.project.shared.retain(|i| i.kind != "geolensMap");
    s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap", "asNew": true})).unwrap();
    s.project.shared.retain(|i| i.kind != "geolensMap");
    s.run("share.removeItem", &json!({"item": new["item"]})).unwrap();
    assert_eq!(rows_of(&analyze_map(&mut s, &c)), ["pontos upload update"]);
}

#[cfg(not(target_arch = "wasm32"))]
fn analyze_while_publishing_map(partial: bool) {
    use crate::analysis::control::Control;
    use crate::cmd::exports::{export_land, export_start};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-analyze-meanwhile");
    let (mut s, c) = map_session(&server, &d);
    let key = pontos_key(&s, 0);
    if partial {
        server.behaviour.lock().unwrap().refuse_title = Some("outros");
    }
    let params = json!({"connection": c, "target": "webMap"});
    let run = export_start(&mut s, "share.publishGeoLens", &params).unwrap();
    let started = run.started();
    let done = run.run(&Control::new());

    // A script can analyze the map before the desktop delivers the publish's result.
    for layer in ["pontos", "outros"] {
        s.run("layer.visibility", &json!({"layer": layer, "visible": false})).unwrap();
    }
    add_layer(&mut s, &d, "novos", POINTS);
    s.run("script.run", &json!({"script": format!("share.analyzeGeoLens {params}")})).unwrap();
    let newer = map_remote(&s);
    assert_eq!(newer.datasets.len(), 1);
    assert_eq!(newer.datasets[0].layer, "novos");
    let result = export_land(&mut s, started, done);
    if partial {
        let error = result.unwrap_err();
        assert!(error.contains("outros: ") && error.contains("pontos (created)"), "{error}");
    } else {
        result.unwrap();
    }
    let after = map_remote(&s);
    assert_eq!(after.analyzed, newer.analyzed);
    assert!(after.datasets.contains(&newer.datasets[0]));
    assert!(after.datasets.iter().any(|d| d.key == key && d.sent && d.shown != partial && d.id.is_some()));
    let rows = rows_of(&analyze_map(&mut s, &c));
    assert!(rows.contains(&"pontos upload update".to_string()), "{rows:?}");
    let outros = if partial { "outros leftOut -" } else { "outros upload update" };
    assert!(rows.contains(&outros.to_string()), "{rows:?}");
    assert_eq!(analyze_pontos(&mut s, &c, json!({})).unwrap()["datasetKey"], key);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_publish_keeps_sent_keys_after_another_analyze() {
    analyze_while_publishing_map(false);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_partial_map_publish_keeps_sent_keys_after_another_analyze() {
    analyze_while_publishing_map(true);
}

#[cfg(not(target_arch = "wasm32"))]
fn set_server_layer(s: &mut Session, server: &GeoLens, id: &str) {
    s.project.map_mut().layers.iter_mut().find(|l| l.name == "outros").unwrap().dataset.source =
        Some(format!("{}/collections/{id}/items", server.api));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_publish_keeps_a_server_layer_named_by_another_analyze() {
    use crate::analysis::control::Control;
    use crate::cmd::exports::{export_land, export_start};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-reference-newer");
    let (mut s, c) = map_session(&server, &d);
    let id = "3f6c1f62-8d1e-4c5a-9a43-2f6f0b3c7d11";
    set_server_layer(&mut s, &server, id);
    s.run("layer.visibility", &json!({"layer": "outros", "visible": false})).unwrap();
    assert!(rows_of(&analyze_map(&mut s, &c)).contains(&"outros leftOut -".to_string()));
    let run = export_start(&mut s, "share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    let started = run.started();
    let done = run.run(&Control::new());
    let named = json!({"connection": c, "target": "webMap", "includeHidden": ["outros"]});
    s.run("script.run", &json!({"script": format!("share.analyzeGeoLens {named}")})).unwrap();
    export_land(&mut s, started, done).unwrap();
    s.run("project.save", &json!({})).unwrap();
    publish_map(&mut s, &c, json!({})).unwrap();
    let applied = server.applied();
    let layers = applied.last().unwrap()["maps"][0]["layers"].as_array().unwrap();
    assert!(layers.iter().any(|l| l["dataset_id"] == id && l["visible"] == false));
    assert_eq!(map_remote(&s).datasets.iter().filter(|d| d.key.is_empty()).count(), 1);

    // A successful removal forgets the old reference, even if its hidden source comes back.
    set_server_layer(&mut s, &server, "3f6c1f62-8d1e-4c5a-9a43-2f6f0b3c7d22");
    assert_eq!(analyze_map(&mut s, &c)["removedLayers"][0]["name"], "outros");
    publish_map(&mut s, &c, json!({"accept": ["A059"]})).unwrap();
    set_server_layer(&mut s, &server, id);
    assert!(rows_of(&analyze_map(&mut s, &c)).contains(&"outros leftOut -".to_string()));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_older_map_publish_landing_after_a_layer_removal_keeps_the_layer_removed() {
    use crate::analysis::control::Control;
    use crate::cmd::exports::{export_land, export_start};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-overlap-remove");
    let (mut s, c) = map_session(&server, &d);
    let params = json!({"connection": c, "target": "webMap"});
    // Publish once with both layers so both are shown on the map.
    publish_map(&mut s, &c, json!({})).unwrap();
    s.run("project.save", &json!({})).unwrap();

    // Start an earlier publish carrying both layers, but hold off landing its result.
    let earlier = export_start(&mut s, "share.publishGeoLens", &params).unwrap();
    let started = earlier.started();
    let done = earlier.run(&Control::new());

    // Meanwhile remove `outros`, analyze, and land the newer removal publish first.
    s.run("layer.remove", &json!({"layer": "outros"})).unwrap();
    assert_eq!(analyze_map(&mut s, &c)["removedLayers"][0]["name"], "outros");
    s.run("project.save", &json!({})).unwrap();
    publish_map(&mut s, &c, json!({"accept": ["A059"]})).unwrap();
    assert!(map_remote(&s).datasets.iter().any(|d| d.layer == "outros" && !d.shown));

    // Landing the earlier publish afterwards must not flip `outros` back to `shown = true`.
    export_land(&mut s, started, done).unwrap();
    assert!(map_remote(&s).datasets.iter().any(|d| d.layer == "outros" && !d.shown));
    let next = analyze_map(&mut s, &c);
    assert_eq!(next["removedLayers"].as_array().map_or(0, Vec::len), 0, "{next}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_older_map_publish_landing_after_a_newer_stopped_one_keeps_what_the_newer_sent() {
    use crate::analysis::control::Control;
    use crate::cmd::exports::{export_land, export_start};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    // The newer publish is from the same project, or from a copy saved meanwhile.
    for copied in [false, true] {
        let server = GeoLens::new();
        let d = dir("map-overlap-stopped");
        let (mut s, c) = map_session(&server, &d);
        let other =
            s.run("connection.new", &json!({"kind": "ogcapi", "address": server.api, "auth": "header", "keyName": "X-Api-Key"})).unwrap();
        s.run("connection.login", &json!({"id": other["id"], "apiKey": KEY, "allowInsecure": true})).unwrap();

        // Start an earlier publish, but hold off landing its result.
        let earlier = export_start(&mut s, "share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
        let started = earlier.started();
        let done = earlier.run(&Control::new());

        // Meanwhile a newer publish through another connection sends the renamed layer and stops.
        s.run("layer.rename", &json!({"layer": "pontos", "name": "points"})).unwrap();
        if copied {
            s.run("project.save", &json!({"path": d.0.join("copy.rgis")})).unwrap();
        }
        analyze_map(&mut s, &other["id"]);
        server.behaviour.lock().unwrap().refuse_title = Some("outros");
        publish_map(&mut s, &other["id"], json!({"update": true})).unwrap_err();
        let newer = map_remote(&s);
        assert!(newer.datasets.iter().any(|d| d.layer == "points" && d.sent), "{newer:?}");
        assert_eq!(newer.dataset_id, None, "a stopped publish didn't write the map");

        export_land(&mut s, started, done).unwrap();
        let landed = map_remote(&s);
        let of = |r: &RemoteItem, layer: &str| {
            let d = r.datasets.iter().find(|d| d.layer == layer).unwrap();
            if d.project.is_empty() { r.project.clone() } else { d.project.clone() }
        };
        assert_eq!(of(&landed, "points"), newer.project, "{landed:?}");
        if copied {
            // The earlier publish wrote the map, so a publish of it from the copy asks first.
            assert!(landed.project.ends_with("m.rgis"), "{landed:?}");
            assert_eq!(of(&landed, "outros"), landed.project, "{landed:?}");
        } else {
            assert_eq!((&landed.project, &landed.connection), (&newer.project, &newer.connection));
        }
        assert!(landed.dataset_id.is_some() && landed.datasets.iter().all(|d| d.sent && d.shown && d.id.is_some()), "{landed:?}");
    }
}

/// A layer published alone and with its map share one dataset: of two that overlap, the one begun
/// last keeps its publisher on the layer's item and in the map's record, whichever lands last.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_older_publish_of_a_dataset_keeps_the_newer_publisher_alone_or_with_a_map() {
    use crate::analysis::control::Control;
    use crate::cmd::exports::{export_land, export_start};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    // Whether the older publish is the map's, whether the map was published before, and whether the
    // layer's reply is lost.
    let cases = [(false, true, false), (false, true, true), (true, true, false), (true, true, true), (true, false, false)];
    for (map_first, before, lost) in cases {
        let server = GeoLens::new();
        let d = dir("map-layer-overlap");
        let (mut s, c) = session(&server, &d);
        let layer = json!({"connection": c, "layer": "pontos", "update": true});
        let map = json!({"connection": c, "target": "webMap", "update": true});
        let key = s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap()["datasetKey"].clone();
        s.run("project.save", &json!({"path": d.0.join("m.rgis")})).unwrap();
        s.run("share.publishGeoLens", &layer).unwrap();
        analyze_map(&mut s, &c);
        if before {
            s.run("share.publishGeoLens", &map).unwrap();
            s.run("project.save", &json!({})).unwrap();
        }
        let case = format!("map first: {map_first}, before: {before}, lost: {lost}");
        let lose = |on: bool| server.behaviour.lock().unwrap().fail = on.then_some(("datasets", 504));

        let (older, newer) = if map_first { (&map, &layer) } else { (&layer, &map) };
        let run = export_start(&mut s, "share.publishGeoLens", older).unwrap();
        let started = run.started();
        lose(lost && !map_first);
        let done = run.run(&Control::new());
        lose(false);

        // The newer one is from a copy of the project.
        s.run("project.save", &json!({"path": d.0.join("copy.rgis")})).unwrap();
        lose(lost && map_first);
        let sent = s.run("share.publishGeoLens", newer);
        lose(false);
        assert_eq!(sent.is_err(), lost && map_first, "{case}: {sent:?}");

        let publishers = |s: &Session| {
            let own = geolens_items(s).into_iter().find(|i| i.kind == "geolens").unwrap().remote.unwrap();
            assert_eq!(key, own.dataset_key);
            let map = map_remote(s);
            let listed = map.datasets.iter().find(|d| d.key == own.dataset_key).unwrap();
            let of = if listed.project.is_empty() { map.project.clone() } else { listed.project.clone() };
            (own.project, listed.sent.then_some(of))
        };
        let landed = export_land(&mut s, started, done);
        assert_eq!(landed.is_err(), lost && !map_first, "{case}: {landed:?}");
        let (own, listed) = publishers(&s);
        assert!(own.ends_with("copy.rgis"), "{case}: {own}");
        assert!(listed.as_ref().is_some_and(|p| p.ends_with("copy.rgis")), "{case}: {listed:?}");

        // One begun after both is the newest again.
        s.run("project.save", &json!({"path": d.0.join("m.rgis")})).unwrap();
        s.run("share.publishGeoLens", older).unwrap();
        let (own, listed) = publishers(&s);
        assert!(own.ends_with("m.rgis") && listed.is_some_and(|p| p.ends_with("m.rgis")), "{case}: {own}");
    }
}

/// Sequence numbers follow synchronous dispatch, not when a worker reaches capabilities; servers
/// with the same dataset key do not suppress each other; an older confirmed create fills a missing
/// id and link left by a newer unconfirmed publish; and reopening a saved project reconciles its
/// stale publisher when an older completion lands.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn dataset_publish_sequence_edge_cases() {
    use crate::analysis::control::Control;
    use crate::cmd::exports::{export_land, export_start};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());

    // 1. Sequence follows dispatch order even when the older worker runs after the newer finishes.
    for map_first in [false, true] {
        let server = GeoLens::new();
        let d = dir("dispatch-order");
        let (mut s, c) = session(&server, &d);
        let layer = json!({"connection": c, "layer": "pontos", "update": true});
        let map = json!({"connection": c, "target": "webMap", "update": true});
        s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap();
        s.run("project.save", &json!({"path": d.0.join("m.rgis")})).unwrap();
        s.run("share.publishGeoLens", &layer).unwrap();
        analyze_map(&mut s, &c);
        s.run("share.publishGeoLens", &map).unwrap();
        s.run("project.save", &json!({})).unwrap();

        let (older, newer) = if map_first { (&map, &layer) } else { (&layer, &map) };
        let run = export_start(&mut s, "share.publishGeoLens", older).unwrap();
        let started = run.started();

        // Run the newer publish to completion before the older worker executes capabilities().
        s.run("project.save", &json!({"path": d.0.join("copy.rgis")})).unwrap();
        s.run("share.publishGeoLens", newer).unwrap();

        let done = run.run(&Control::new());
        export_land(&mut s, started, done).unwrap();
        let own = geolens_items(&s).into_iter().find(|i| i.kind == "geolens").unwrap().remote.unwrap();
        assert!(own.project.ends_with("copy.rgis"), "map_first={map_first}: {}", own.project);
    }

    // 2. Two servers sharing the same dataset key are tracked independently.
    {
        let server_a = GeoLens::new();
        let server_b = GeoLens::new();
        let d = dir("two-servers");
        let (mut s, c_a) = session(&server_a, &d);
        let c_b = s
            .run("connection.new", &json!({"kind": "ogcapi", "address": server_b.api, "auth": "header", "keyName": "X-Api-Key"}))
            .unwrap()["id"]
            .clone();
        s.run("connection.login", &json!({"id": c_b, "apiKey": KEY, "allowInsecure": true})).unwrap();
        let a_info = s.run("share.analyzeGeoLens", &json!({"connection": c_a, "layer": "pontos"})).unwrap();
        let b_info = s.run("share.analyzeGeoLens", &json!({"connection": c_b, "layer": "pontos"})).unwrap();
        let shared_key = a_info["datasetKey"].as_str().unwrap().to_string();
        for item in &mut s.project.shared {
            if item.id == b_info["item"].as_u64().unwrap() as u32 {
                item.remote.as_mut().unwrap().dataset_key = shared_key.clone();
            }
        }
        s.run("project.save", &json!({"path": d.0.join("m.rgis")})).unwrap();

        let pub_a = json!({"connection": c_a, "layer": "pontos", "item": a_info["item"], "update": true});
        let pub_b = json!({"connection": c_b, "layer": "pontos", "item": b_info["item"], "update": true});
        let run_a = export_start(&mut s, "share.publishGeoLens", &pub_a).unwrap();
        let started_a = run_a.started();
        let done_a = run_a.run(&Control::new());

        // Server B publishes later and lands first with the same dataset key.
        s.run("share.publishGeoLens", &pub_b).unwrap();
        export_land(&mut s, started_a, done_a).unwrap();

        let item_a = geolens_items(&s).into_iter().find(|i| i.id == a_info["item"].as_u64().unwrap() as u32).unwrap();
        let remote_a = item_a.remote.unwrap();
        assert!(remote_a.project.ends_with("m.rgis"), "{}", remote_a.project);
        assert!(remote_a.dataset_id.is_some(), "server A dataset_id missing");
        assert!(!item_a.path.is_empty(), "server A link missing");
    }

    // 3. An older confirmed create fills dataset_id and link when a newer publish lost its reply.
    {
        let server = GeoLens::new();
        let d = dir("fill-confirmed-create");
        let (mut s, c) = session(&server, &d);
        let layer = json!({"connection": c, "layer": "pontos", "update": true});
        s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap();
        s.run("project.save", &json!({"path": d.0.join("m.rgis")})).unwrap();

        let run = export_start(&mut s, "share.publishGeoLens", &layer).unwrap();
        let started = run.started();
        let done = run.run(&Control::new());

        s.run("project.save", &json!({"path": d.0.join("copy.rgis")})).unwrap();
        server.behaviour.lock().unwrap().fail = Some(("datasets", 504));
        assert!(s.run("share.publishGeoLens", &layer).is_err());
        server.behaviour.lock().unwrap().fail = None;

        export_land(&mut s, started, done).unwrap();
        let own = geolens_items(&s).into_iter().find(|i| i.kind == "geolens").unwrap();
        let remote = own.remote.unwrap();
        assert!(remote.project.ends_with("copy.rgis"), "{}", remote.project);
        assert!(remote.dataset_id.is_some(), "missing dataset_id from older confirmed create");
        assert!(!own.path.is_empty(), "missing link from older confirmed create");
    }

    // 4. Reopening a saved project with a stale publisher reconciles it when an older callback lands.
    {
        let server = GeoLens::new();
        let d = dir("reopened-reconcile");
        let (mut s, c) = session(&server, &d);
        let orig = d.0.join("m.rgis");
        let copy = d.0.join("copy.rgis");
        let layer = json!({"connection": c, "layer": "pontos"});
        let layer_update = json!({"connection": c, "layer": "pontos", "update": true});
        let map_update = json!({"connection": c, "target": "webMap", "update": true});
        s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap();
        s.run("project.save", &json!({"path": orig})).unwrap();
        s.run("share.publishGeoLens", &layer_update).unwrap();
        analyze_map(&mut s, &c);
        s.run("project.save", &json!({})).unwrap();

        s.run("project.save", &json!({"path": copy})).unwrap();
        let run = export_start(&mut s, "share.publishGeoLens", &layer_update).unwrap();
        let started = run.started();
        let done = run.run(&Control::new());

        // Newer map publish from copy lands first, then user reopens orig.
        s.run("share.publishGeoLens", &map_update).unwrap();
        s.run("project.open", &json!({"path": orig})).unwrap();
        // (As if it was last published over another connection to the server.)
        for item in &mut s.project.shared {
            item.remote.as_mut().unwrap().connection = "another".into();
        }
        export_land(&mut s, started, done).unwrap();
        let own = geolens_items(&s).into_iter().find(|i| i.kind == "geolens").unwrap().remote.unwrap();
        assert_eq!(c, own.connection, "the newer publish's connection comes with its project");

        let err = s.run("share.publishGeoLens", &layer).unwrap_err();
        assert!(err.starts_with("(publish.update)") && err.contains("copy.rgis"), "{err}");
    }
}

/// As above, for a map that shows only layers read from the server, so no dataset is sent.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_older_map_publish_landing_after_a_newer_lost_map_reply_keeps_the_newer_publisher() {
    use crate::analysis::control::Control;
    use crate::cmd::exports::{export_land, export_start};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-overlap-map-only");
    let (mut s, c) = map_session(&server, &d);
    for (layer, id) in s.project.map_mut().layers.iter_mut().zip(["11", "22"]) {
        layer.dataset.source = Some(format!("{}/collections/3f6c1f62-8d1e-4c5a-9a43-2f6f0b3c7d{id}/items", server.api));
    }
    analyze_map(&mut s, &c);
    let other =
        s.run("connection.new", &json!({"kind": "ogcapi", "address": server.api, "auth": "header", "keyName": "X-Api-Key"})).unwrap();
    s.run("connection.login", &json!({"id": other["id"], "apiKey": KEY, "allowInsecure": true})).unwrap();

    let earlier = export_start(&mut s, "share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    let started = earlier.started();
    let done = earlier.run(&Control::new());

    analyze_map(&mut s, &other["id"]);
    server.behaviour.lock().unwrap().fail = Some(("maps", 504));
    let error = publish_map(&mut s, &other["id"], json!({"update": true})).unwrap_err();
    assert!(error.starts_with("(publish.unconfirmed)"), "{error}");
    assert!(server.applied().iter().all(|m| m["datasets"].as_array().is_none_or(Vec::is_empty)));
    let newer = map_remote(&s);

    export_land(&mut s, started, done).unwrap();
    let landed = map_remote(&s);
    assert_eq!((&landed.project, &landed.connection), (&newer.project, &newer.connection));
    assert!(landed.dataset_id.is_some(), "the earlier publish wrote the map: {landed:?}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_lost_map_reply_keeps_the_original_server_layer_after_another_analyze() {
    use crate::analysis::control::Control;
    use crate::cmd::exports::{export_land, export_start};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for changed in [false, true] {
        let server = GeoLens::new();
        let d = dir("map-reference-lost");
        let (mut s, c) = map_session(&server, &d);
        let id = "3f6c1f62-8d1e-4c5a-9a43-2f6f0b3c7d11";
        set_server_layer(&mut s, &server, id);
        s.run("layer.visibility", &json!({"layer": "outros", "visible": false})).unwrap();
        let named = json!({"connection": c, "target": "webMap", "includeHidden": ["outros"]});
        s.run("share.analyzeGeoLens", &named).unwrap();
        s.run("project.save", &json!({})).unwrap();
        server.behaviour.lock().unwrap().fail = Some(("maps", 504));
        let params = json!({"connection": c, "target": "webMap"});
        let run = export_start(&mut s, "share.publishGeoLens", &params).unwrap();
        let started = run.started();
        let done = run.run(&Control::new());
        server.behaviour.lock().unwrap().fail = None;
        if changed {
            set_server_layer(&mut s, &server, "3f6c1f62-8d1e-4c5a-9a43-2f6f0b3c7d22");
        }
        let analyze = if changed { named } else { params };
        s.run("script.run", &json!({"script": format!("share.analyzeGeoLens {analyze}")})).unwrap();
        assert!(export_land(&mut s, started, done).unwrap_err().starts_with("(publish.unconfirmed)"));
        if changed {
            assert!(rows_of(&analyze_map(&mut s, &c)).contains(&"outros leftOut -".to_string()));
            set_server_layer(&mut s, &server, id);
        }
        assert!(rows_of(&analyze_map(&mut s, &c)).contains(&"outros dataset -".to_string()));
        publish_map(&mut s, &c, json!({})).unwrap();
        assert_eq!(server.applied().last().unwrap()["maps"][0]["layers"].as_array().unwrap().len(), 2);
    }
}

/// The names given while a map publishes are the ones its item and its layer's own item keep.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_and_a_layer_renamed_while_the_map_publishes_keep_their_new_names() {
    use crate::analysis::control::Control;
    use crate::cmd::exports::{export_land, export_start};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-renamed-meanwhile");
    let (mut s, c) = session(&server, &d);
    let own = s.run("share.analyzeGeoLens", &json!({"connection": c})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("m.rgis")})).unwrap();
    s.run("share.publishGeoLens", &json!({"connection": c})).unwrap();
    analyze_map(&mut s, &c);
    let run = export_start(&mut s, "share.publishGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    let started = run.started();
    let done = run.run(&Control::new());
    s.run("map.rename", &json!({"name": "City"})).unwrap();
    s.run("layer.rename", &json!({"layer": "pontos", "name": "points"})).unwrap();
    s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "points", "item": own["item"]})).unwrap();
    export_land(&mut s, started, done).unwrap();
    let named = |i: &SharedItem| (i.source.clone(), i.name.clone(), i.remote.as_ref().unwrap().map.clone());
    let [map, layer] = ["City", "points"].map(|n| (n.to_string(), n.to_string(), "City".to_string()));
    assert_eq!(map_items(&s).iter().map(named).collect::<Vec<_>>(), [map]);
    assert_eq!(geolens_items(&s).iter().filter(|i| i.kind != "geolensMap").map(named).collect::<Vec<_>>(), [layer]);
    // The next publish updates the same map and dataset.
    analyze_map(&mut s, &c);
    publish_map(&mut s, &c, json!({})).unwrap();
    let state = server.state.lock().unwrap();
    assert_eq!((state.maps.len(), state.datasets.len()), (1, 1));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_renamed_layer_is_asked_for_its_item_and_not_given_another_maps_dataset() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-renamed-layer");
    let (mut s, c) = map_session(&server, &d);
    publish_map(&mut s, &c, json!({})).unwrap();
    let own = analyze_pontos(&mut s, &c, json!({})).unwrap();
    s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap();
    s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap", "asNew": true})).unwrap();
    s.run("layer.rename", &json!({"layer": "pontos", "name": "stops"})).unwrap();
    let error = s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "stops"})).unwrap_err();
    assert!(error.contains(&format!("shared item {} (pontos) is its own", own["item"])), "{error}");
    let named = s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "stops", "item": own["item"]})).unwrap();
    assert_eq!(named["datasetKey"], own["datasetKey"]);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_sends_nothing_of_a_switched_off_tile_layer_and_says_a_dropped_query() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-left-out");
    let (mut s, c) = map_session(&server, &d);
    let tile = |name: &str, visible: bool| rustgis_map::TileLayer {
        visible,
        overlay: true,
        ..rustgis_map::TileLayer::new(name, rustgis_map::TileKind::Raster, "https://tiles.example.org/{z}/{x}/{y}.png")
    };
    s.project.map_mut().tiles = vec![tile("Draft imagery", false), tile("Parks tiles", true)];
    let id = "3f6c1f62-8d1e-4c5a-9a43-2f6f0b3c7d11";
    let o = s.project.map_mut().layers.iter_mut().find(|l| l.name == "outros").unwrap();
    o.dataset.source = Some(format!("{}/collections/{id}/items", server.api));
    s.run("layer.definitionQuery", &json!({"layer": "outros", "where": "n = 1"})).unwrap();
    let analyzed = analyze_map(&mut s, &c);
    let row = analyzed["layers"].as_array().unwrap().iter().find(|l| l["name"] == "outros").unwrap();
    assert_eq!((&row["shows"], &row["definitionQuery"]), (&json!("dataset"), &json!("n = 1")));
    let lost = |v: &Value| v["loss"].as_array().unwrap().iter().any(|l| l["layer"] == "outros" && l["path"] == "layers[outros].filter");
    assert!(lost(&analyzed), "{}", analyzed["loss"]);
    assert!(s.notices.iter().any(|n| n.loss().is_some() && n.text.contains("outros: its definition query isn't applied")));
    assert!(s.notices.iter().any(|n| n.text.contains("Draft imagery are web tile layers switched off")));
    server.forget();
    assert!(lost(&publish_map(&mut s, &c, json!({})).unwrap()));
    let sent: String = server.applied().iter().map(Value::to_string).collect();
    assert!(sent.contains("Parks tiles") && !sent.contains("Draft imagery") && !sent.contains("n = 1"), "{sent}");
    // The query counts as listed, as an uploaded layer's does.
    s.run("layer.definitionQuery", &json!({"layer": "outros", "where": ""})).unwrap();
    s.run("project.save", &json!({})).unwrap();
    assert!(publish_map(&mut s, &c, json!({})).unwrap_err().starts_with("(publish.changed)"));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_last_published_from_another_project_file_is_updated_only_when_told() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("copy-after");
    let (mut s, c) = map_session(&server, &d);
    publish_map(&mut s, &c, json!({})).unwrap();
    // Saved under another name after the publish, so the copy knows of it.
    s.run("project.save", &json!({"path": d.0.join("copy.rgis")})).unwrap();
    server.forget();
    let error = publish_map(&mut s, &c, json!({})).unwrap_err();
    assert!(error.starts_with("(publish.update) Map was last published to this GeoLens map from"), "{error}");
    assert!(server.asked().is_empty(), "{:?}", server.paths());
    publish_map(&mut s, &c, json!({"update": true})).unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_maps_item_of_another_server_or_with_a_damaged_key_is_refused() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-item-refused");
    let (mut s, c) = map_session(&server, &d);
    fn remote(s: &mut Session) -> &mut RemoteItem {
        s.project.shared.iter_mut().find(|i| i.kind == "geolensMap").unwrap().remote.as_mut().unwrap()
    }
    let named = json!({"connection": c, "target": "webMap", "item": map_items(&s)[0].id});
    let before = remote(&mut s).clone();
    server.forget();
    let mut refused = |change: &dyn Fn(&mut RemoteItem), says: &str| {
        change(remote(&mut s));
        for command in ["share.analyzeGeoLens", "share.publishGeoLens"] {
            let error = s.run(command, &named).unwrap_err();
            assert!(error.contains(says), "{command}: {error}");
        }
        *remote(&mut s) = before.clone();
    };
    refused(&|r| r.server = "https://other.example.org/api".into(), "was published to https://other.example.org/api");
    refused(&|r| r.dataset_key = "Not a key".into(), "a key that can't be sent");
    refused(&|r| r.datasets[0].key = "../x".into(), "a key that can't be sent");
    assert!(server.asked().is_empty(), "{:?}", server.paths());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_leaves_a_dataset_that_another_layers_item_has_now() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-key-taken");
    let (mut s, c) = map_session(&server, &d);
    publish_map(&mut s, &c, json!({})).unwrap();
    let key = pontos_key(&s, 0);
    let outros = s.map().layers.iter().find(|l| l.name == "outros").unwrap().id;
    let mut i = item(90, true);
    (i.source, i.name) = ("outros".into(), "outros".into());
    let r = i.remote.as_mut().unwrap();
    (r.server, r.dataset_key, r.map, r.layer_id) = (server.api.clone(), key.clone(), s.map().name.clone(), Some(outros));
    s.project.shared.push(i);
    let analyzed = analyze_map(&mut s, &c);
    let row = analyzed["layers"].as_array().unwrap().iter().find(|l| l["name"] == "pontos").unwrap();
    assert_ne!(row["datasetKey"], json!(key), "{analyzed}");
}

/// A published map whose layer pontos has an item of its own for the map's dataset, and its copy, in
/// view, with that layer renamed points; then the map is deleted. The map's name, the ids of the
/// map's item and the layer's, and the dataset's key.
#[cfg(not(target_arch = "wasm32"))]
fn deleted_with_a_copy(s: &mut Session, c: &Value) -> (String, u32, Value, String) {
    publish_map(s, c, json!({})).unwrap();
    let key = pontos_key(s, 0);
    let own = analyze_pontos(s, c, json!({})).unwrap()["item"].clone();
    s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap();
    let (name, item) = (s.map().name.clone(), map_items(s)[0].id);
    s.run("map.duplicate", &json!({"name": "Copy"})).unwrap();
    s.run("map.activate", &json!({"name": "Copy"})).unwrap();
    s.run("layer.rename", &json!({"layer": "pontos", "name": "points"})).unwrap();
    s.run("map.remove", &json!({"name": name})).unwrap();
    (name, item, own, key)
}

/// The id of the dataset that shared item `item` was published to.
#[cfg(not(target_arch = "wasm32"))]
fn dataset_of(s: &Session, item: &Value) -> Value {
    let i = s.project.shared.iter().find(|i| json!(i.id) == *item).unwrap();
    json!(i.remote.as_ref().unwrap().dataset_id.as_ref().unwrap())
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_layer_isnt_given_the_dataset_a_map_shows_another_layer_from() {
    use crate::analysis::control::Control;
    use crate::cmd::exports::{export_land, export_start};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-shows-dataset");
    let (mut s, c) = map_session(&server, &d);
    let (_, item, own, key) = deleted_with_a_copy(&mut s, &c);
    let of = |layer: &str| json!({"connection": c, "layer": layer, "item": own});
    let shown = "a GeoLens map shows points (map Copy) from the dataset of shared item";
    // Deleted, or missing from the project under the name recorded, the map leaves its layer to its
    // copy; or the copy has taken the GeoLens map.
    for map in [Some(""), Some("Gone"), None] {
        match map {
            Some(map) => s.project.shared.iter_mut().find(|i| i.id == item).unwrap().remote.as_mut().unwrap().map = map.into(),
            None => {
                s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap", "item": item})).unwrap();
            }
        }
        server.forget();
        for command in ["share.analyzeGeoLens", "share.publishGeoLens"] {
            let error = s.run(command, &of("outros")).unwrap_err();
            assert!(error.contains(shown) && error.contains("name this layer's own item") && server.asked().is_empty(), "{map:?} {error}");
        }
    }
    let bound = s.project.shared.iter().find(|i| json!(i.id) == own).unwrap().remote.as_ref().unwrap().map.clone();
    assert_eq!(bound, "", "the refused item stays with no layer");
    // Nor is it offered to another layer that has the item's name now.
    let outros = s.map().layers.iter().find(|l| l.name == "outros").unwrap().id;
    s.run("layer.rename", &json!({"layer": "outros", "name": "pontos"})).unwrap();
    assert_eq!(crate::cmd::geolens::reusable_item(&s, &server.api, outros), None);
    // With points gone it can be taken, but not once Undo brings points back while Analyze runs.
    s.run("layer.remove", &json!({"layer": "points"})).unwrap();
    let run = export_start(&mut s, "share.analyzeGeoLens", &of("pontos")).unwrap();
    let started = run.started();
    let done = run.run(&Control::new());
    assert!(s.undo());
    let error = export_land(&mut s, started, done).unwrap_err();
    assert!(error.contains(shown), "{error}");
    // The layer the map shows from it takes it, and keeps it, once no other has the item's name.
    assert!(s.run("share.analyzeGeoLens", &of("points")).unwrap_err().contains("a layer still in the project"));
    s.run("layer.rename", &json!({"layer": "pontos", "name": "outros"})).unwrap();
    for _ in 0..2 {
        assert_eq!(s.run("share.analyzeGeoLens", &of("points")).unwrap()["datasetKey"], json!(key));
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn two_maps_left_with_one_dataset_by_undo_dont_publish_over_each_other() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for copy_takes_the_map in [false, true] {
        let server = GeoLens::new();
        let d = dir("map-undo-dataset");
        let (mut s, c) = map_session(&server, &d);
        let (name, item, own, key) = deleted_with_a_copy(&mut s, &c);
        let taken = if copy_takes_the_map {
            json!({"connection": c, "target": "webMap", "item": item})
        } else {
            json!({"connection": c, "layer": "points", "item": own})
        };
        s.run("share.analyzeGeoLens", &taken).unwrap();
        let dataset = dataset_of(&s, &own);
        assert!(s.undo());
        s.run("project.save", &json!({})).unwrap();
        // The layer with the item, and the map whose GeoLens map shows the dataset.
        let (at, layer, of, shows) =
            if copy_takes_the_map { (name.as_str(), "pontos", "Copy", "points") } else { ("Copy", "points", name.as_str(), "pontos") };
        s.run("map.activate", &json!({"name": at})).unwrap();
        server.forget();
        for command in ["share.analyzeGeoLens", "share.publishGeoLens"] {
            for more in [json!({}), json!({"item": own})] {
                let mut p = json!({"connection": c, "layer": layer});
                p.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
                let error = s.run(command, &p).unwrap_err();
                assert!(
                    error.contains(&format!("a GeoLens map shows {shows} (map {of}) from the dataset"))
                        && error.contains(&format!("publishing the map {of} again"))
                        && !error.contains("own item"),
                    "{command} {p} {error}"
                );
            }
        }
        assert!(server.asked().is_empty(), "nothing is sent");
        let new = s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": layer, "asNew": true})).unwrap();
        assert_ne!(new["datasetKey"], json!(key));
        // Published again, the other map shows a dataset of its own, and the layer keeps this one.
        s.run("map.activate", &json!({"name": of})).unwrap();
        let analyzed = analyze_map(&mut s, &c);
        let row = analyzed["layers"].as_array().unwrap().iter().find(|l| l["name"] == shows).unwrap();
        assert_ne!(row["datasetKey"], json!(key), "{analyzed}");
        // The layer that showed the dataset leaves the GeoLens map for the new one, which is asked.
        assert!(publish_map(&mut s, &c, json!({})).unwrap_err().contains("(A059)"));
        publish_map(&mut s, &c, json!({"accept": ["A059"]})).unwrap();
        s.run("map.activate", &json!({"name": at})).unwrap();
        let done = s.run("share.publishGeoLens", &json!({"connection": c, "layer": layer, "item": own})).unwrap();
        assert_eq!((&done["status"], &done["datasetId"]), (&json!("updated"), &dataset), "{done}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_layer_keeps_its_maps_dataset_when_renamed_or_moved_to_another_map() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-dataset-kept");
    let (mut s, c) = map_session(&server, &d);
    publish_map(&mut s, &c, json!({})).unwrap();
    let own = analyze_pontos(&mut s, &c, json!({})).unwrap()["item"].clone();
    let dataset = dataset_of(&s, &own);
    let name = s.map().name.clone();
    let publish = |s: &mut Session, layer: &str| {
        s.run("project.save", &json!({})).unwrap();
        let done = s.run("share.publishGeoLens", &json!({"connection": c, "layer": layer})).unwrap();
        assert_eq!((&done["status"], &done["datasetId"]), (&json!("updated"), &dataset), "{done}");
    };
    publish(&mut s, "pontos");
    publish(&mut s, "pontos");
    let points = json!({"connection": c, "layer": "points", "item": own});
    s.run("layer.rename", &json!({"layer": "pontos", "name": "points"})).unwrap();
    s.run("share.analyzeGeoLens", &points).unwrap();
    publish(&mut s, "points");
    // The layer leaves its map, and its copy in another goes on with the dataset.
    s.run("map.duplicate", &json!({"name": "Copy"})).unwrap();
    s.run("map.activate", &json!({"name": name})).unwrap();
    s.run("layer.remove", &json!({"layer": "points"})).unwrap();
    s.run("map.activate", &json!({"name": "Copy"})).unwrap();
    s.run("share.analyzeGeoLens", &points).unwrap();
    publish(&mut s, "points");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_maps_analyze_isnt_recorded_for_a_map_that_took_its_name() {
    use crate::analysis::control::Control;
    use crate::cmd::exports::{export_land, export_start};
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-replaced");
    let (mut s, c) = map_session(&server, &d);
    s.project.shared.clear();
    let run = export_start(&mut s, "share.analyzeGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    let started = run.started();
    let done = run.run(&Control::new());
    let name = s.map().name.clone();
    s.run("map.duplicate", &json!({"name": "Copy"})).unwrap();
    s.run("map.remove", &json!({"name": name})).unwrap();
    s.run("map.rename", &json!({"name": name})).unwrap();
    let error = export_land(&mut s, started, done).unwrap_err();
    assert!(error.contains("renamed or removed while Analyze ran"), "{error}");
    assert!(map_items(&s).is_empty());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn undo_gives_a_maps_item_to_none_of_two_maps_with_its_name() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-two-names");
    let (mut s, c) = map_session(&server, &d);
    publish_map(&mut s, &c, json!({})).unwrap();
    let name = s.map().name.clone();
    // As an opened project can hold: whose the item is can't be told once one is renamed.
    s.project.maps.push(rustgis_map::Map::new(name.clone()));
    s.run("map.rename", &json!({"name": "Other"})).unwrap();
    assert_eq!(map_remote(&s).map, "");
    assert!(s.undo());
    assert_eq!(s.project.maps.iter().filter(|m| m.name == name).count(), 2);
    assert_eq!(map_remote(&s).map, "");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_publish_shows_the_servers_group_names_on_one_line() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-group-names");
    let (mut s, c) = map_session(&server, &d);
    let error = publish_map(&mut s, &c, json!({"shareWithGroups": ["Nobody"]})).unwrap_err();
    assert!(error.contains("Office annex"), "{error}");
    let done = publish_map(&mut s, &c, json!({})).unwrap();
    assert_eq!((&done["visibility"], &done["groups"]), (&json!("private"), &json!([{"id": FIELD_CREW, "name": "Field crew A"}])));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_id_that_isnt_an_id_is_left_out() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-bad-id");
    let (mut s, c) = map_session(&server, &d);
    server.behaviour.lock().unwrap().map_id = Some("../x?y=\nz");
    let done = publish_map(&mut s, &c, json!({})).unwrap();
    assert_eq!((&done["mapId"], map_remote(&s).dataset_id), (&Value::Null, None));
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
        let said = s.notices_since(mark);
        let said: Vec<_> = said.iter().filter(|n| n.text.contains("field alias")).collect();
        assert!(said.iter().all(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedOverLimit)), "a loss: {said:?}");
        said.iter().map(|n| n.text.clone()).collect()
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

    // One of just the length goes whole. One longer is cut, which isn't said of one left out.
    named(&mut s, "wide", &|i| Some("x".repeat(if i < 499 { 500 } else { 501 })));
    server.forget();
    let cut = "wide: 1 field alias(es) are cut to 500 characters, the most GeoLens takes";
    let both = format!("GeoLens cuts or leaves out 2 part(s): {left}; {cut}");
    assert_eq!(publish(&mut s, "wide"), [both.clone(), both]);
    let sent = &server.applied()[0]["datasets"][0]["attributes"];
    assert!(sent.as_array().unwrap().iter().all(|a| a["title"] == "x".repeat(500)), "{sent}");

    // The same two cuts in a map are one loss notice, separate from any changes of style.
    for command in ["share.analyzeGeoLens", "share.publishGeoLens"] {
        let mark = s.notice_mark();
        let result = s.run(command, &json!({"connection": c, "target": "webMap"})).unwrap();
        let said = s.notices_since(mark);
        let aliases: Vec<_> = said.iter().filter(|n| n.text.contains("field alias")).collect();
        assert_eq!(aliases.len(), 1, "{command}: {aliases:?}");
        assert_eq!(aliases[0].loss(), Some(rustgis_data::loss::LossCode::DroppedOverLimit), "{command}");
        assert!(aliases[0].text.contains(left) && aliases[0].text.contains(cut), "{aliases:?}");
        let fields: Vec<_> = result["loss"].as_array().unwrap().iter().filter(|l| l["path"] == "layers[wide].fields").collect();
        assert_eq!(fields.len(), 2);
        assert!(fields.iter().all(|l| l["kind"] == "symbol_style"));
        s.run("project.save", &json!({})).unwrap();
    }

    // The layer's name is the dataset's title.
    for (n, cut) in [(500, false), (501, true)] {
        let name = "n".repeat(n);
        s.run("layer.addData", &json!({"path": d.0.join("pontos.geojson")})).unwrap();
        s.map_mut().layers.iter_mut().find(|l| l.name.starts_with("pontos")).unwrap().name = name.clone();
        let mark = s.notice_mark();
        server.forget();
        publish(&mut s, &name);
        let said: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("its name is cut to 500")).map(|n| n.loss()).collect();
        assert_eq!(said, vec![Some(rustgis_data::loss::LossCode::DroppedOverLimit); if cut { 2 } else { 0 }], "{n}");
        assert_eq!(server.applied()[0]["datasets"][0]["title"], "n".repeat(500));
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_layer_reports_alias_and_title_limits_once_per_command() {
    use rustgis_data::loss::LossCode;
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("layer-limits");
    let (mut s, c) = session(&server, &d);
    let layer = &mut s.map_mut().layers[0];
    layer.name = "n".repeat(501);
    for field in &mut layer.dataset.fields {
        field.alias = Some("x".repeat(501));
    }
    let target = json!({"connection": c, "layer": layer.name});
    for command in ["share.analyzeGeoLens", "share.publishGeoLens"] {
        s.project.name = "p".repeat(201);
        let mark = s.notice_mark();
        s.run(command, &target).unwrap();
        let losses: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedOverLimit)).collect();
        assert_eq!(losses.len(), 1, "{command}");
        let text = &losses[0].text;
        assert!(text.contains("cuts or leaves out 3 part(s)"), "{command}: {text}");
        assert!(text.contains("2 field alias(es) are cut to 500"), "{command}: {text}");
        assert!(text.contains("its name is cut to 500"), "{command}: {text}");
        assert!(text.contains("project's name is sent to GeoLens cut to 200"), "{command}: {text}");
        s.run("project.save", &json!({"path": d.0.join("limits.rgis")})).unwrap();
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_stopped_map_publish_reports_only_the_aliases_of_datasets_taken() {
    use rustgis_data::loss::LossCode;
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-aliases");
    let (mut s, c) = session(&server, &d);
    let properties: serde_json::Map<String, Value> = (0..501).map(|n| (format!("f{n:03}"), json!(n))).collect();
    let feature = json!({"type": "Feature", "properties": properties, "geometry": {"type": "Point", "coordinates": [1, 1]}});
    add_layer(&mut s, &d, "wide", &json!({"type": "FeatureCollection", "features": [feature]}).to_string());
    let map = s.map_mut();
    map.name = "Survey".into();
    map.bookmarks.push(rustgis_map::Bookmark::new("b".repeat(121), map.camera));
    for l in &mut map.layers {
        for (i, f) in l.dataset.fields.iter_mut().enumerate() {
            f.alias = Some(if l.name == "wide" { format!("Field {i}") } else { "x".repeat(501) });
        }
    }
    s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("m.rgis")})).unwrap();

    // Refusal at the joint apply, then at the map-only retry.
    for refused in [Some("Survey"), Some("pontos"), Some("wide"), None] {
        {
            let mut be = server.behaviour.lock().unwrap();
            be.refuse_title = refused;
            be.fail = refused.is_none().then_some(("maps", 409));
        }
        let mark = s.notice_mark();
        let count = |s: &Session| s.losses_given().iter().find(|(c, _)| *c == LossCode::DroppedOverLimit).unwrap().1;
        let before = count(&s);
        let error = publish_map(&mut s, &c, json!({})).unwrap_err();
        assert!(error.contains("The datasets were sent and the map wasn't"), "{error}");
        assert_eq!(count(&s), before + 1, "{refused:?}");
        let losses: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss().is_some()).collect();
        assert_eq!(losses.len(), 1, "{refused:?}: {losses:?}");
        let text = &losses[0].text;
        assert_eq!(text.contains("wide: 1 field alias(es) aren't published"), refused != Some("wide"), "{text}");
        assert_eq!(text.contains("pontos: "), refused != Some("pontos"), "{text}");
        assert!(!text.contains("bookmark"), "{text}");
        s.run("project.save", &json!({})).unwrap();
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_stopped_map_publish_reports_a_dataset_title_cut_but_not_a_map_display_name_cut() {
    use rustgis_data::loss::LossCode;
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for (n, cut) in [(500, false), (501, true)] {
        let server = GeoLens::new();
        let d = dir("map-dataset-title");
        let (mut s, c) = session(&server, &d);
        s.map_mut().name = "Survey".into();
        s.map_mut().layers[0].name = "n".repeat(n);
        let analyzed = s.run("share.analyzeGeoLens", &json!({"connection": c, "target": "webMap"})).unwrap();
        assert_eq!(analyzed["manifest"]["layers"][0]["display_name"], "n".repeat(255));
        s.run("project.save", &json!({"path": d.0.join("m.rgis")})).unwrap();

        server.behaviour.lock().unwrap().refuse_title = Some("Survey");
        let count = |s: &Session| s.losses_given().iter().find(|(c, _)| *c == LossCode::DroppedOverLimit).unwrap().1;
        let before = count(&s);
        let mark = s.notice_mark();
        let error = publish_map(&mut s, &c, json!({})).unwrap_err();
        assert!(error.contains("a synthetic map refusal"), "{error}");
        assert_eq!(server.applied()[0]["datasets"][0]["title"], "n".repeat(500));
        assert!(map_remote(&s).datasets[0].id.is_some());
        assert_eq!(count(&s), before + u64::from(cut), "{n}");
        let losses: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss().is_some()).collect();
        assert_eq!(losses.len(), usize::from(cut), "{n}: {losses:?}");
        if cut {
            assert!(losses[0].text.contains("title is cut to 500") && !losses[0].text.contains("cut to 255"), "{losses:?}");
        }
    }
}

/// The project's name goes along as the manifest's catalog title.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_project_name_that_is_sent_cut_is_said() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("catalog-title");
    let (mut s, c) = map_session(&server, &d);
    for (n, cut) in [(200, false), (201, true)] {
        for target in [json!({"connection": c, "layer": "pontos"}), json!({"connection": c, "target": "webMap"})] {
            s.project.name = "p".repeat(n);
            server.forget();
            for command in ["share.analyzeGeoLens", "share.publishGeoLens"] {
                let mark = s.notice_mark();
                s.run(command, &target).unwrap();
                let said: Vec<_> = s
                    .notices_since(mark)
                    .iter()
                    .filter(|n| n.text.contains("project's name is sent to GeoLens cut to 200"))
                    .map(|n| n.loss())
                    .collect();
                assert_eq!(said, vec![Some(rustgis_data::loss::LossCode::DroppedOverLimit); usize::from(cut)], "{command} {target} {n}");
                s.run("project.save", &json!({})).unwrap();
            }
            let applied = server.applied();
            assert!(!applied.is_empty() && applied.iter().all(|m| m["catalog"]["title"] == "p".repeat(200)), "{applied:?}");
        }
    }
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

/// A map's requests refused for the login, or for a reason the server gives, are said as a layer's
/// are; once the datasets are in, with what went.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_publish_says_a_refused_request_in_words() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-refused");
    let (mut s, c) = map_session(&server, &d);
    let refuse = |path: &'static str, status: u16, detail: &str| {
        server.behaviour.lock().unwrap().instead = Some((path, status, json!({"detail": detail, "status": status})));
    };
    for path in ["/api/ingest/upload", "/api/ingest/manifest/apply"] {
        refuse(path, 401, "Not authenticated");
        let error = publish_map(&mut s, &c, json!({})).unwrap_err();
        assert!(error.starts_with("(publish.login) GeoLens didn't accept the connection's API key"), "{path}: {error}");
        refuse(path, 403, "Uploads are closed");
        let error = publish_map(&mut s, &c, json!({})).unwrap_err();
        assert_eq!(error, "GeoLens refused the request: Uploads are closed (http status 403)", "{path}");
    }
    server.behaviour.lock().unwrap().instead = None;
    for (part, sent) in [("datasets", 1), ("maps", 2)] {
        server.behaviour.lock().unwrap().fail = Some((part, 401));
        server.forget();
        let error = publish_map(&mut s, &c, json!({})).unwrap_err();
        assert!(error.starts_with("(publish.login) GeoLens didn't accept") && !error.contains(".."), "{part}: {error}");
        assert_eq!(server.applied().len(), sent, "{part}: {error}");
    }
}

/// A dataset deleted in GeoLens is made again at another address, whether the map or its layer on
/// its own published it before.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_publish_says_which_datasets_were_gone_and_made_again() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-datasets-gone");
    let (mut s, c) = session(&server, &d);
    s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("m.rgis")})).unwrap();
    s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap();
    analyze_map(&mut s, &c);
    let gone = |s: &mut Session| -> Vec<String> {
        let mark = s.notice_mark();
        publish_map(s, &c, json!({})).unwrap();
        s.notices_since(mark).iter().filter(|n| n.text.contains("is gone")).map(|n| n.text.clone()).collect()
    };
    let said = |s: &Session, id: &str| {
        let server = &map_remote(s).server;
        format!(
            "{server}: the dataset pontos was published to before ({id}) is gone, so GeoLens made a new one, private unless this publish shares it"
        )
    };
    server.state.lock().unwrap().datasets.clear();
    assert_eq!(gone(&mut s), [said(&s, "dataset-1")], "published by its layer");
    assert_eq!(gone(&mut s), Vec::<String>::new(), "still there");
    let id = map_remote(&s).datasets[0].id.clone().unwrap();
    server.state.lock().unwrap().datasets.clear();
    assert_eq!(gone(&mut s), [said(&s, &id)], "published by the map");
}

/// Deletes every dataset on the server, and has the next ones take new ids.
#[cfg(not(target_arch = "wasm32"))]
fn delete_datasets(server: &GeoLens) {
    let datasets = &mut server.state.lock().unwrap().datasets;
    let ids = datasets.len();
    datasets.iter_mut().for_each(|(key, _)| *key = "deleted".into());
    datasets.extend((0..ids).map(|n| ("deleted".into(), format!("deleted-{n}"))));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_dataset_made_again_by_a_map_publish_leaves_nothing_of_the_one_that_is_gone() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-datasets-replaced");
    let (mut s, c) = session(&server, &d);
    s.run("share.analyzeGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap();
    s.run("project.save", &json!({"path": d.0.join("m.rgis")})).unwrap();
    s.run("share.publishGeoLens", &json!({"connection": c, "layer": "pontos"})).unwrap();
    analyze_map(&mut s, &c);
    let held = |s: &Session| {
        let item = geolens_items(s).remove(0);
        (item.remote.unwrap().dataset_id, map_remote(s).datasets[0].id.clone(), item.path)
    };
    let first = held(&s).0.unwrap();
    publish_map(&mut s, &c, json!({})).unwrap();
    assert_eq!(held(&s).0.as_ref(), Some(&first), "the same dataset");

    delete_datasets(&server);
    publish_map(&mut s, &c, json!({})).unwrap();
    let (id, on_map, link) = held(&s);
    let id = id.unwrap();
    assert!(id != first && on_map.as_ref() == Some(&id), "{first}, then {id} and {on_map:?}");
    assert!(link.ends_with(&format!("/datasets/{id}")), "{link}");

    // The new one's id isn't known when its import can't be followed; the old one's is no longer it.
    delete_datasets(&server);
    server.state.lock().unwrap().statuses = vec!["not_found"];
    publish_map(&mut s, &c, json!({})).unwrap_err();
    assert_eq!(held(&s), (None, None, String::new()));

    // An update that can't be followed is still of the same dataset.
    publish_map(&mut s, &c, json!({"update": true})).unwrap();
    let before = held(&s);
    assert!(before.0.is_some());
    server.state.lock().unwrap().statuses = vec!["not_found"];
    publish_map(&mut s, &c, json!({})).unwrap_err();
    assert_eq!(held(&s), before);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_item_published_and_then_removed_comes_back_as_published() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for fails in [true, false] {
        let server = GeoLens::new();
        let d = dir(&format!("map-item-removed-{fails}"));
        let (mut s, c) = map_session(&server, &d);
        let mut published = Vec::new();
        let ran = s.guarded("Task", true, |s| {
            publish_map(s, &c, json!({}))?;
            published = map_items(s);
            s.run("share.removeItem", &json!({"item": published[0].id}))?;
            if fails { Err("a later step failed".into()) } else { Ok(Value::Null) }
        });
        assert_eq!(ran.is_err(), fails, "{ran:?}");
        if !fails {
            assert!(map_items(&s).is_empty());
            s.run("edit.undo", &Value::Null).unwrap();
        }
        assert!(published[0].published());
        assert_eq!(map_items(&s), published);
        if fails {
            continue;
        }
        // Published once more, then taken out by Redo and brought back.
        delete_datasets(&server);
        publish_map(&mut s, &c, json!({"description": "again"})).unwrap();
        let again = map_items(&s);
        assert_ne!(again[0].remote, published[0].remote);
        s.run("edit.redo", &Value::Null).unwrap();
        assert!(map_items(&s).is_empty());
        s.run("edit.undo", &Value::Null).unwrap();
        assert_eq!(map_items(&s), again);
    }
}

/// Its removal and the step after it undone, the item is published, and a script that takes both
/// steps again fails.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_item_comes_back_as_published_after_a_script_that_redid_its_removal_failed() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    for redos in [1, 2] {
        let server = GeoLens::new();
        let d = dir(&format!("map-item-redone-{redos}"));
        let (mut s, c) = map_session(&server, &d);
        let id = map_items(&s)[0].id;
        s.run("share.removeItem", &json!({"item": id})).unwrap();
        s.run("map.new", &json!({"name": "Later"})).unwrap();
        for _ in 0..2 {
            s.run("edit.undo", &Value::Null).unwrap();
        }
        publish_map(&mut s, &c, json!({})).unwrap();
        let published = map_items(&s);
        assert!(published[0].published());
        let script = format!("{}layer.remove {{\"layer\":\"nope\"}}", "edit.redo {}\n".repeat(redos));
        let error = s.run("script.run", &json!({"script": script})).unwrap_err();
        assert!(error.contains("nope"), "{error}");
        assert_eq!(map_items(&s), published, "{redos}");
        s.run("project.save", &json!({})).unwrap();
        assert_eq!(publish_map(&mut s, &c, json!({})).unwrap()["status"], "updated", "{redos}");
    }
}

/// The project's tables are on no map, so Analyze and the answer say they stay behind; the notes
/// GeoLens keeps with the map don't name them.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_publish_says_the_projects_tables_stay_behind() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-tables");
    let (mut s, c) = map_session(&server, &d);
    assert_eq!(analyze_map(&mut s, &c)["tablesLeftOut"], json!([]));
    s.run("layer.addDataText", &json!({"fileName": "staff.csv", "text": "name\nAda\n"})).unwrap();
    let left = "the project's tables have no geometry, so they aren't published: 'staff'";
    let mark = s.notice_mark();
    assert_eq!(analyze_map(&mut s, &c)["tablesLeftOut"], json!(["staff"]));
    let answer = publish_map(&mut s, &c, json!({})).unwrap();
    assert_eq!(answer["tablesLeftOut"], json!(["staff"]));
    let said: Vec<bool> = s.notices_since(mark).iter().filter(|n| n.text.contains(left)).map(|n| n.loss().is_none()).collect();
    assert_eq!(said, [true, true], "Analyze says it, then Publish, neither as a loss of the map's");
    assert!(server.applied().iter().all(|m| !m.to_string().contains("staff")), "{:?}", server.applied());
}

/// A zoom stands for a scale at the equator only, which Analyze says of a map with a scale limit.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_map_analyze_says_a_scale_limit_shifts_with_latitude() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let server = GeoLens::new();
    let d = dir("map-scales");
    let (mut s, c) = map_session(&server, &d);
    let said = |s: &mut Session| {
        let mark = s.notice_mark();
        analyze_map(s, &c);
        s.notices_since(mark).iter().filter(|n| n.text.contains("at the equator")).count()
    };
    assert_eq!(said(&mut s), 0);
    s.map_mut().layers[0].min_scale = Some(100_000.0);
    assert_eq!(said(&mut s), 1, "a layer's");
    let l = &mut s.map_mut().layers[0];
    l.min_scale = None;
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    l.labels.default.max_scale = Some(5_000.0);
    assert_eq!(said(&mut s), 1, "its labels'");
}
