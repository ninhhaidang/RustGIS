//! Regression tests for file isolation on byte/text imports, S3 session/scope boundaries,
//! DuckDB SQL secret stripping across durable saves/peers, and output URL/capability redaction.
use super::*;
use crate::policy::{AgentAccess, Call, Effect, Effects, Narrow, Outcome, Pending, Revocation, Scope, command_effects};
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

fn fixture_marker(tag: &str) -> String {
    format!("fixture-{tag}-marker")
}

fn assistant_scope(id: u64) -> (Scope, Arc<Live>) {
    let live = Arc::new(Live(AtomicBool::new(true)));
    (Scope::assistant(id, live.clone()), live)
}

fn agent_scope(access: AgentAccess, label: &str) -> Scope {
    Scope::agent(access, false, label, None, Arc::new(Live(AtomicBool::new(true))))
}

fn pending(s: &Session, scope: &Scope, call: &Call) -> Pending {
    match s.review(scope, call) {
        Outcome::NeedsApproval(p) => p,
        Outcome::Refused(e) => panic!("refused instead of a review: {e}"),
        Outcome::Allowed => panic!("expected approval requirement"),
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn add_data_bytes_and_text_strip_paths_and_never_read_local_sidecars() {
    use base64::Engine;

    let dir = std::env::temp_dir().join(format!("rustgis-sidecar-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let mut red = tiny_skia::Pixmap::new(8, 8).unwrap();
    red.fill(tiny_skia::Color::from_rgba8(220, 30, 30, 255));
    std::fs::write(dir.join("red.png"), red.encode_png().unwrap()).unwrap();
    std::fs::create_dir_all(dir.join("folder.png")).unwrap();

    let kml = r#"<kml xmlns="http://www.opengis.net/kml/2.2"><Document>
<Placemark><name>Pin</name><Point><coordinates>10.5,40.5</coordinates></Point></Placemark>
<GroundOverlay><name>SidecarRed</name><Icon><href>red.png</href></Icon><LatLonBox><north>41</north><south>40</south><east>11</east><west>10</west></LatLonBox></GroundOverlay>
<GroundOverlay><name>SidecarFolder</name><Icon><href>folder.png</href></Icon><LatLonBox><north>41</north><south>40</south><east>11</east><west>10</west></LatLonBox></GroundOverlay>
</Document></kml>"#;
    let kml_path = dir.join("doc.kml");
    std::fs::write(&kml_path, kml).unwrap();

    // Baseline: layer.addData reading a local file (Effect::Files) does read red.png beside doc.kml.
    let mut local = Session::new(Project::default());
    local.run("layer.addData", &json!({"path": kml_path.display().to_string()})).unwrap();
    assert!(local.map().layer_by_name("SidecarRed").is_some(), "local file addData should read sidecar");

    let b64 = base64::engine::general_purpose::STANDARD.encode(kml.as_bytes());
    let raw_name = kml_path.display().to_string();

    // Path-like fileName is refused at policy review for scopes without Effect::Files (Plugin(edit),
    // Agent(Refuse), Item), and even when Effect::Files IS held (User, approved Assistant,
    // Plugin(edit+files), Agent(Allow)), layer.addDataBytes strips directory components and NEVER
    // reads or probes local sidecars on disk.
    {
        let mut s = Session::new(Project::default());
        isolate_plugins();
        let params = json!({"fileName": raw_name, "data": b64});
        plugin("bytes-edit-only", &["edit"]);
        assert!(forward(&mut s, "bytes-edit-only", "layer.addDataBytes", params.clone()).is_err());
        // Plain leaf fileName works with just 'edit' and still never reads sidecars.
        forward(&mut s, "bytes-edit-only", "layer.addDataBytes", json!({"fileName": "doc.kml", "data": b64})).unwrap();
        assert!(s.map().layer_by_name("SidecarRed").is_none());
        rustgis_plugins::unload("bytes-edit-only");

        assert!(s.run_scoped(agent_scope(AgentAccess::Refuse, "mcp"), &Call::command("layer.addDataBytes", params.clone())).is_err());
        let item_err = s.narrowed(Narrow::Item { kind: "task", name: "item".into() }, |s| s.run("layer.addDataBytes", &params)).unwrap();
        assert!(item_err.is_err());
    }

    for mode in ["user", "assistant", "plugin-files", "mcp-allow"] {
        let mut s = Session::new(Project::default());
        isolate_plugins();
        let params = json!({"fileName": raw_name, "data": b64});
        let r = match mode {
            "user" => s.run("layer.addDataBytes", &params).unwrap(),
            "assistant" => {
                let (scope, _) = assistant_scope(19001);
                let call = Call::command("layer.addDataBytes", params);
                match s.review(&scope, &call) {
                    Outcome::NeedsApproval(p) => s.run_permitted(scope, p.allow(), &call).unwrap(),
                    Outcome::Allowed => s.run_scoped(scope, &call).unwrap(),
                    Outcome::Refused(e) => panic!("assistant refused: {e}"),
                }
            }
            "plugin-files" => {
                plugin("bytes-files", &["edit", "files"]);
                let out = forward(&mut s, "bytes-files", "layer.addDataBytes", params).unwrap();
                rustgis_plugins::unload("bytes-files");
                out
            }
            "mcp-allow" => {
                let scope = agent_scope(AgentAccess::Allow, "mcp-allow");
                s.run_scoped(scope, &Call::command("layer.addDataBytes", params)).unwrap()
            }
            _ => panic!("unexpected mode: {mode}"),
        };
        assert!(s.map().layer_by_name("SidecarRed").is_none(), "{mode}: sidecar raster must not be read: {r}");
        assert!(
            s.map().layers.iter().all(|l| l.dataset.source.as_deref() != Some(raw_name.as_str())),
            "{mode}: directory path must be stripped from dataset.source"
        );
        // Must not probe folder.png on disk ("isn't a file" only happens when disk metadata is inspected).
        assert!(
            !s.notices.iter().any(|n| n.text.contains("isn't a file")),
            "{mode}: local disk must not be probed for overlays: {:?}",
            s.notices
        );
    }

    // layer.addDataText with a path-shaped fileName also strips directories and never reads sidecars.
    let mut text_session = Session::new(Project::default());
    text_session.run("layer.addDataText", &json!({"fileName": raw_name, "format": "kml", "text": kml})).unwrap();
    assert!(text_session.map().layer_by_name("SidecarRed").is_none());
    assert!(!text_session.notices.iter().any(|n| n.text.contains("isn't a file")));

    // add_named_bytes (used by URL downloads) with a path-shaped name also never reads local sidecars.
    let mut dl_session = Session::new(Project::default());
    crate::cmd::raster::add_named_bytes(&mut dl_session, &json!({}), raw_name, kml.as_bytes().to_vec(), None).unwrap();
    assert!(dl_session.map().layer_by_name("SidecarRed").is_none());

    // Directory-only or empty fileNames are rejected cleanly.
    let mut bad_session = Session::new(Project::default());
    for bad_name in ["", "   ", "/", "nested/dir/", r"C:\temp\dir\"] {
        assert!(
            bad_session.run("layer.addDataBytes", &json!({"fileName": bad_name, "data": b64})).is_err(),
            "expected error for fileName {bad_name:?}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn jpeg2000_bytes_require_files_authority() {
    isolate_plugins();
    let mut s = Session::new(Project::default());

    for clean in ["scene.tif", "doc.kml", "points.geojson"] {
        let p = json!({"fileName": clean, "data": ""});
        let effects = command_effects(s.registry.get("layer.addDataBytes").unwrap(), &p);
        assert!(!effects.contains(Effect::Files), "{clean} must not carry Effect::Files: {effects:?}");
    }

    for jp2 in ["scene.jp2", "nested/dir/scene.j2k", r"C:\imagery\TILE.JP2"] {
        let p = json!({"fileName": jp2, "data": "AAAA"});
        let effects = command_effects(s.registry.get("layer.addDataBytes").unwrap(), &p);
        assert!(effects.contains(Effect::Files), "{jp2} must require Effect::Files");

        let call = Call::command("layer.addDataBytes", p.clone());
        let (assistant, _) = assistant_scope(19010);
        let _ = pending(&s, &assistant, &call);
        assert!(s.run_scoped(assistant, &call).is_err(), "{jp2}: unapproved assistant must be refused");

        let mcp_refuse = agent_scope(AgentAccess::Refuse, "jp2-mcp");
        assert!(matches!(s.review(&mcp_refuse, &call), Outcome::Refused(_)));
        assert!(s.run_scoped(mcp_refuse, &call).is_err());

        let item_res = s.narrowed(Narrow::Item { kind: "task", name: "jp2-item".into() }, |s| s.run("layer.addDataBytes", &p)).unwrap();
        assert!(item_res.is_err(), "{jp2}: imported item must be refused");

        plugin("jp2-edit", &["edit"]);
        let err = forward(&mut s, "jp2-edit", "layer.addDataBytes", p).unwrap_err();
        rustgis_plugins::unload("jp2-edit");
        assert!(err.contains("'files' permission"), "{jp2}: {err}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn s3_session_and_scope_isolation_and_plain_urls() {
    if isolate_process_test("tests::scopes_and_redaction::s3_session_and_scope_isolation_and_plain_urls") {
        return;
    }
    use crate::render::rustgis_tiles::s3;
    use rustgis_data::secrets::MemorySecrets;

    let (base, _seen) = serve_s3();
    let mut a = Session::new(Project::default());
    a.database_logins.set_store(Some(Arc::new(MemorySecrets::new())));
    let conn_id = a
        .run(
            "connection.new",
            &json!({
                "kind": "s3",
                "name": "SavedS3",
                "address": base,
                "options": {"credentials": "keys", "buckets": "s3-test-bucket", "region": "us-east-1"}
            }),
        )
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    a.run(
        "connection.login",
        &json!({
            "id": conn_id,
            "accessKeyId": fixture_marker("saved-id"),
            "secretAccessKey": fixture_marker("saved-s3"),
            "remember": true
        }),
    )
    .unwrap();
    let binding = a.s3_binding(&conn_id).unwrap().to_string();

    // Also add an in-memory signed S3 connection in process state through Session `a`.
    a.run(
        "s3.connect",
        &json!({
            "name": "manual-signed-s3",
            "endpoint": base,
            "buckets": ["s3-test-bucket"],
            "accessKeyId": fixture_marker("manual-id"),
            "secretAccessKey": fixture_marker("manual-s3")
        }),
    )
    .unwrap();

    // Another Session `b` does NOT own Session `a`'s saved S3 binding:
    let mut b = Session::new(Project::default());
    let b_conns = b.run("s3.connections", &Value::Null).unwrap();
    let b_text = b_conns.to_string();
    assert!(!b_text.contains("SavedS3") && !b_text.contains(&conn_id) && !b_text.contains(&binding), "{b_text}");
    assert!(b.run("s3.list", &json!({"connection": "SavedS3"})).is_err());
    assert!(b.run("s3.list", &json!({"connection": conn_id, "bucket": "extra-bucket"})).is_err());
    assert!(
        !s3::saved_connection(&binding).unwrap().0.buckets.iter().any(|bk| bk == "extra-bucket"),
        "Session b must not grant extra buckets on Session a's saved binding"
    );
    assert!(b.run("s3.disconnect", &json!({"name": "SavedS3"})).is_err());
    assert!(b.run("s3.disconnect", &json!({"name": conn_id})).is_err());
    assert!(s3::saved_connection(&binding).is_some(), "Session a's saved binding must remain active");

    // Non-User scopes on Session `a`:
    // 1. s3.connections hides saved and signed connections.
    plugin("s3-net", &["edit", "network"]);
    let plug_conns = forward(&mut a, "s3-net", "s3.connections", json!({})).unwrap();
    assert_eq!(plug_conns["connections"], json!([]), "{plug_conns}");

    let (assistant, _) = assistant_scope(19020);
    let asst_conns = a.run_scoped(assistant.clone(), &Call::command("s3.connections", json!({}))).unwrap();
    assert_eq!(asst_conns["connections"], json!([]), "{asst_conns}");

    let mcp_allow = agent_scope(AgentAccess::Allow, "mcp-allow");
    let mcp_conns = a.run_scoped(mcp_allow.clone(), &Call::command("s3.connections", json!({}))).unwrap();
    assert_eq!(mcp_conns["connections"], json!([]), "{mcp_conns}");

    let item_conns =
        a.narrowed(Narrow::Item { kind: "task", name: "item".into() }, |s| s.run("s3.connections", &json!({}))).unwrap().unwrap();
    assert_eq!(item_conns["connections"], json!([]), "{item_conns}");

    // 2. s3.list with "connection" or bucket-less listing requires Effect::Reserved.
    for reserved_params in [json!({"connection": "SavedS3"}), json!({"connection": "SavedS3", "bucket": "extra-bucket"}), json!({})] {
        let effects = command_effects(a.registry.get("s3.list").unwrap(), &reserved_params);
        assert!(effects.contains(Effect::Reserved), "{reserved_params} must carry Effect::Reserved");
        let call = Call::command("s3.list", reserved_params.clone());
        assert!(forward(&mut a, "s3-net", "s3.list", reserved_params.clone()).is_err());
        assert!(a.run_scoped(mcp_allow.clone(), &call).is_err());
        assert!(a.run_scoped(agent_scope(AgentAccess::Refuse, "mcp-refuse"), &call).is_err());
        let item_err = a.narrowed(Narrow::Item { kind: "task", name: "item".into() }, |s| s.run("s3.list", &reserved_params)).unwrap();
        assert!(item_err.is_err());
        let p = pending(&a, &assistant, &call);
        assert!(!p.review().remember, "Reserved S3 connection use must require per-call approval");
        assert!(a.run_scoped(assistant.clone(), &call).is_err());
    }
    assert!(
        !s3::saved_connection(&binding).unwrap().0.buckets.iter().any(|bk| bk == "extra-bucket"),
        "non-User callers must never mutate saved bucket grants"
    );
    assert!(forward(&mut a, "s3-net", "s3.disconnect", json!({"name": "SavedS3"})).is_err());
    rustgis_plugins::unload("s3-net");

    // 3. Authorized User call to s3.list strips rustgis-s3:<binding>@ from objects[].url.
    let listed = a.run("s3.list", &json!({"connection": "SavedS3", "bucket": "s3-test-bucket", "prefix": "data/"})).unwrap();
    let out_text = listed.to_string();
    assert_eq!(listed["objects"][0]["url"], "s3://s3-test-bucket/data/places.geojson");
    assert!(!out_text.contains("rustgis-s3:"), "capability leaked in s3.list: {out_text}");
    assert!(!out_text.contains(&binding), "binding token leaked in s3.list: {out_text}");
    assert!(!out_text.contains("fixture-"), "secret leaked in s3.list: {out_text}");
}

#[test]
fn duckdb_sql_and_add_sql_strip_secrets_across_saves_and_peers() {
    use crate::cmd::notebook::{Cell, CellKind, Notebook};
    use crate::project::{Task, TaskStep};
    use rustgis_data::{Dataset, Field, FieldType, GeometryType};
    use rustgis_map::Layer;
    use rustgis_map::source::{DuckdbOrigin, SourceLayer};

    let s3_val = fixture_marker("duck-s3");
    let s3_sec = s3_val.as_str();
    let set_val = fixture_marker("duck-set");
    let set_sec = set_val.as_str();
    let url_val = fixture_marker("duck-url");
    let url_sec = url_val.as_str();
    let pg_val = fixture_marker("duck-pg");
    let pg_sec = pg_val.as_str();
    let sql_val = fixture_marker("sql-in");
    let sql_pw = sql_val.as_str();
    let db_val = fixture_marker("sql-db");
    let db_url_sec = db_val.as_str();

    let lossy_sql = format!(
        "CREATE OR REPLACE PERSISTENT SECRET s1 (TYPE S3, KEY_ID 'TESTFIXTUREKEYID', SECRET '{s3_sec}'); \
         SET s3_secret_access_key = '{set_sec}'; \
         SELECT * FROM read_parquet('https://data.example.org/p.parquet?api_key={url_sec}&v=1') \
         JOIN postgres_scan('host=db.internal dbname=gis user=reader password={pg_sec}', 'public', 'roads') ON true"
    );

    let make_duck_layer = |name: &str, sql: &str| -> Layer {
        let ds = Dataset::new(name, GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
        let mut layer = Layer::new(1, ds);
        let mut src = SourceLayer::default();
        src.duckdb = Some(DuckdbOrigin {
            sql: Some(sql.into()),
            database: Some("warehouse.duckdb".into()),
            table: None,
            crs: None,
            family: rustgis_data::source::Family::Points,
        });
        layer.source = Some(src);
        layer
    };

    // Clean SQL produces zero credential notices and survives untouched.
    let clean_sql = "SELECT id, geom FROM roads WHERE kind = 'primary'";
    let mut clean_session = Session::new(Project::default());
    clean_session.map_mut().add_layer(make_duck_layer("CleanDuck", clean_sql));
    let (clean_text, clean_report) = clean_session.project.saved_text(None).unwrap();
    assert_eq!(clean_report.layer_addresses(), 0, "clean DuckDB SQL must not report stripped credentials");
    assert!(clean_text.contains(clean_sql));

    // Lossy SQL strips every secret across .rgis, .rgismap, .rgislyr, .rgispkg, .rgismpk, and peer_text.
    let mut s = Session::new(Project::default());
    s.map_mut().add_layer(make_duck_layer("LossyDuck", &lossy_sql));

    let assert_no_duck_secrets = |label: &str, text: &str| {
        for secret in [s3_sec, set_sec, url_sec, pg_sec, "TESTFIXTUREKEYID"] {
            assert!(!text.contains(secret), "{label} leaked {secret}: {text}");
        }
        assert!(text.contains("https://data.example.org/p.parquet?v=1"), "{label} lost clean URL query: {text}");
    };

    let (rgis_text, rgis_report) = s.project.saved_text(None).unwrap();
    assert!(rgis_report.layer_addresses() > 0, "lossy DuckDB SQL must report stripped credentials");
    assert_no_duck_secrets(".rgis", &rgis_text);

    // Identical-save restore preserves the live session's DuckDB SQL on immediate reopen
    // (Project::from_json), whereas import/cold reopen (Project::from_import_json or altered bytes)
    // and open_peer_text never rehydrate secrets.
    let imported = Project::from_import_json(&rgis_text, None).unwrap();
    let imported_sql =
        imported.map().layer_by_name("LossyDuck").unwrap().source.as_ref().unwrap().duckdb.as_ref().unwrap().sql.as_deref().unwrap();
    assert_no_duck_secrets("import .rgis", imported_sql);

    let cold = Project::from_json(&format!("{rgis_text}\n")).unwrap();
    let cold_sql = cold.map().layer_by_name("LossyDuck").unwrap().source.as_ref().unwrap().duckdb.as_ref().unwrap().sql.as_deref().unwrap();
    assert_no_duck_secrets("cold .rgis", cold_sql);

    let same_process = Project::from_json(&rgis_text).unwrap();
    let restored_sql =
        same_process.map().layer_by_name("LossyDuck").unwrap().source.as_ref().unwrap().duckdb.as_ref().unwrap().sql.as_deref().unwrap();
    assert_eq!(restored_sql, lossy_sql, "identical-save restore keeps in-memory live SQL");

    let (peer_json, peer_out_report) = s.peer_text(crate::Peer::Bridge).unwrap();
    assert!(peer_out_report.layer_addresses() > 0);
    assert_no_duck_secrets("peer_text", &peer_json);
    let mut peer_session = Session::new(Project::default());
    let peer_report = peer_session.open_peer_text(crate::Peer::Bridge, &peer_json).unwrap();
    assert_eq!(peer_report.reconnect, 1, "incoming DuckDB source requires explicit reconnect");
    let peer_sql =
        peer_session.map().layer_by_name("LossyDuck").unwrap().source.as_ref().unwrap().duckdb.as_ref().unwrap().sql.as_deref().unwrap();
    assert_no_duck_secrets("open_peer_text", peer_sql);

    // Replacing a session that held live DuckDB SQL secrets with Embedder peer text counts lost secrets.
    let mut replacing = Session::new(Project::default());
    replacing.map_mut().add_layer(make_duck_layer("LossyDuck", &lossy_sql));
    let embedder_report = replacing.open_peer_text(crate::Peer::Embedder, &peer_json).unwrap();
    assert!(embedder_report.lost() > 0, "replacing live DuckDB SQL secrets via Embedder must report lost");

    // .rgismap, .rgislyr, .rgispkg, and .rgismpk (both regular and mobile) via item_bytes:
    for kind in ["map", "layer", "projectPackage", "mapPackage", "mobilePackage"] {
        s.notices.clear();
        let (_, bytes) = crate::cmd::items::item_bytes(&mut s, kind, &json!({"layer": "LossyDuck"})).unwrap();
        let combined = if kind.ends_with("Package") {
            rustgis_data::zip::read(&bytes)
                .unwrap()
                .into_iter()
                .map(|(_, data)| String::from_utf8_lossy(&data).into_owned())
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            String::from_utf8(bytes).unwrap()
        };
        assert_no_duck_secrets(kind, &combined);
        assert!(
            s.notices.iter().any(|n| n.text.contains("without their keys, tokens, passwords")),
            "{kind} must notify about stripped DuckDB SQL credentials: {:?}",
            s.notices
        );
    }

    // layer.addSql parameter roles (sql, query, database, password) strip secrets across tasks,
    // GP history, models, notebooks, and scripts.
    let add_sql_params = json!({
        "database": format!("postgresql://reader:{db_url_sec}@db.internal/gis"),
        "password": sql_pw,
        "sql": lossy_sql,
        "query": format!("SELECT * FROM read_parquet('https://data.example.org/q.parquet?token={url_sec}')")
    });
    assert!(crate::sources::holds_secret(&add_sql_params));
    assert!(!crate::sources::holds_secret(&json!({"database": "warehouse.duckdb", "sql": clean_sql})));

    let mut wf = Session::new(Project::default());
    wf.project.tasks.push(Task {
        name: "DuckTask".into(),
        description: String::new(),
        steps: vec![TaskStep {
            title: "Query".into(),
            instructions: String::new(),
            command: "layer.addSql".into(),
            params: add_sql_params.clone(),
        }],
    });
    wf.project.notebooks.push(Notebook {
        name: "DuckNb".into(),
        jupyter: None,
        cells: vec![Cell {
            kind: CellKind::Code,
            source: format!("layer.addSql {}\n", add_sql_params),
            output: None,
            error: false,
            jupyter: None,
            ran: None,
        }],
    });
    wf.push_gp_record(crate::GpRecord {
        tool: "SQL Layer".into(),
        id: String::new(),
        params: Value::Null,
        command: Some(("layer.addSql".into(), add_sql_params)),
        at: 0,
        ok: true,
        messages: Vec::new(),
        millis: 1,
        outputs: Vec::new(),
    });

    let (wf_saved, wf_report) = wf.project.saved_text(None).unwrap();
    assert_ne!(wf_report, crate::durable::Report::default());
    for secret in [s3_sec, set_sec, url_sec, pg_sec, sql_pw, db_url_sec] {
        assert!(!wf_saved.contains(secret), "workflow save leaked {secret}: {wf_saved}");
    }
    let (_, task_bytes) = crate::cmd::items::item_bytes(&mut wf, "task", &json!({"task": "DuckTask"})).unwrap();
    let task_text = String::from_utf8(task_bytes).unwrap();
    for secret in [s3_sec, set_sec, url_sec, pg_sec, sql_pw, db_url_sec] {
        assert!(!task_text.contains(secret), ".rgistask leaked {secret}: {task_text}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn outputs_redact_urls_capabilities_and_local_paths_across_scopes() {
    if isolate_process_test("tests::scopes_and_redaction::outputs_redact_urls_capabilities_and_local_paths_across_scopes") {
        return;
    }
    use rustgis_data::secrets::MemorySecrets;

    let hdr_val = fixture_marker("hdr");
    let hdr_sec = hdr_val.as_str();
    let q_val = fixture_marker("qry");
    let q_sec = q_val.as_str();
    let basic_val = fixture_marker("bsc");
    let basic_sec = basic_val.as_str();
    let leg_val = fixture_marker("leg");
    let leg_sec = leg_val.as_str();
    let terr_val = fixture_marker("ter");
    let terr_sec = terr_val.as_str();
    let wms_val = fixture_marker("wms");
    let wms_sec = wms_val.as_str();
    let rast_val = fixture_marker("rst");
    let rast_sec = rast_val.as_str();
    let svc_val = fixture_marker("svc");
    let svc_sec = svc_val.as_str();
    let s3_out_val = fixture_marker("s3out");
    let s3_sec = s3_out_val.as_str();

    let mut s = world();
    s.database_logins.set_store(Some(Arc::new(MemorySecrets::new())));

    // Saved web login + saved S3 login so we have real live rustgis-login: and rustgis-s3: wrappers.
    let web_id = s
        .run(
            "connection.new",
            &json!({"kind": "wms", "address": "https://sec-h04.example.org/wms", "auth": "header", "keyName": "X-Api-Key"}),
        )
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    s.run("connection.login", &json!({"id": web_id, "apiKey": hdr_sec})).unwrap();
    let wrapped_tile = crate::service_logins::request(&mut s, Some(&web_id), "https://sec-h04.example.org/tiles/{z}/{x}/{y}.png").unwrap();
    assert!(wrapped_tile.starts_with("rustgis-login:"));

    let s3_id = s
        .run(
            "connection.new",
            &json!({
                "kind": "s3",
                "name": "SavedBucketS3",
                "address": "https://s3-h04.example.org",
                "options": {"credentials": "keys", "buckets": "priv-bkt", "region": "us-east-1"}
            }),
        )
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    s.run("connection.login", &json!({"id": s3_id, "accessKeyId": fixture_marker("out-id"), "secretAccessKey": s3_sec, "remember": true}))
        .unwrap();
    let s3_binding = s.s3_binding(&s3_id).unwrap().to_string();
    let wrapped_s3_raster = crate::render::rustgis_tiles::s3::bound_url(&s3_binding, "s3://priv-bkt/dem.tif").unwrap();
    assert!(wrapped_s3_raster.starts_with("rustgis-s3:"));

    // 1. Tile layers with query token, basic user:pass, legend token, capability wrapper, and dated time URL.
    let mut t_query = rustgis_map::TileLayer::new(
        "QueryTiles",
        rustgis_map::TileKind::Raster,
        format!("https://user:{basic_sec}@tiles.example.org/{{z}}/{{x}}/{{y}}.png?apikey={q_sec}&style=dark"),
    );
    let legend: rustgis_data::ogc::Legend =
        serde_json::from_value(json!({"url": format!("https://tiles.example.org/legend.png?token={leg_sec}&v=1")})).unwrap();
    t_query.legends.push(legend);
    t_query.time_url = Some(format!("https://tiles.example.org/wmts/{{time}}/{{z}}/{{x}}/{{y}}.png?apikey={q_sec}"));
    s.map_mut().tiles.push(t_query);

    let mut t_cap = rustgis_map::TileLayer::new("CapTiles", rustgis_map::TileKind::Raster, wrapped_tile.clone());
    t_cap.connection = web_id.clone();
    s.map_mut().tiles.push(t_cap);

    // Turn on time slider so time.info includes tiles[].url.
    s.map_mut().time = Some(rustgis_map::time::TimeSlider::spanning(
        rustgis_data::time::parse_input(&json!("2020")).unwrap(),
        rustgis_data::time::parse_input(&json!("2025")).unwrap(),
    ));

    // 2. WMS queryable layer with secret query parameter and capability wrapper.
    let wms_caps = format!(
        r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
<Service><Title>Sec WMS</Title></Service>
<Capability><Request>
<GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://sec-h04.example.org/wms?token={wms_sec}&amp;"/></Get></HTTP></DCPType></GetMap>
<GetFeatureInfo><Format>application/geo+json</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://sec-h04.example.org/info?token={wms_sec}&amp;"/></Get></HTTP></DCPType></GetFeatureInfo>
</Request>
<Layer queryable="1"><Title>Root</Title><CRS>EPSG:3857</CRS><Layer><Name>roads</Name><Title>SecRoads</Title></Layer></Layer>
</Capability></WMS_Capabilities>"#
    );
    s.run(
        "service.add",
        &json!({"url": format!("https://sec-h04.example.org/wms?token={wms_sec}"), "layer": "roads", "text": wms_caps, "connection": web_id}),
    )
    .unwrap();
    s.run("map.goToXY", &json!({"lon": 8.5, "lat": 47.4, "scale": 10000})).unwrap();

    // 3. Terrain with query api_key.
    s.map_mut().view.terrain = Some(rustgis_map::view::Terrain {
        source: rustgis_map::view::TerrainSource::Tiles {
            url: format!("https://terrain.example.org/{{z}}/{{x}}/{{y}}.png?api_key={terr_sec}&fmt=png"),
            encoding: rustgis_map::view::TerrainEncoding::default(),
        },
        exaggeration: 1.5,
        block: None,
        water: None,
    });

    // 4. Rasters: one local filesystem path, one URL with ?token=..., and one rustgis-s3: wrapper.
    let local_raster_path = "/tmp/private-user-dir/secret_elevation.tif";
    let make_raster_layer = |id: u32, name: &str, src: &str, in_place: bool| -> rustgis_map::Layer {
        let r = rustgis_data::raster::Raster::new(
            name,
            4,
            4,
            vec![vec![1.0; 16]],
            rustgis_data::raster::GeoTransform { origin_x: 0.0, origin_y: 4.0, pixel_width: 1.0, pixel_height: -1.0 },
            rustgis_data::raster::Crs::LonLat,
            None,
            rustgis_data::raster::ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        let rl = if in_place { rustgis_map::RasterLayer::in_place(r, src) } else { rustgis_map::RasterLayer::from_path(r, src) };
        let mut l = rustgis_map::Layer::new_raster(id, name, rl);
        l.dataset.source = Some(src.to_string());
        l
    };
    s.map_mut().add_layer(make_raster_layer(901, "LocalDem", local_raster_path, false));
    s.map_mut().add_layer(make_raster_layer(902, "UrlDem", &format!("https://rasters.example.org/dem.tif?token={rast_sec}&band=1"), true));
    s.map_mut().add_layer(make_raster_layer(903, "S3Dem", &wrapped_s3_raster, true));

    let assert_clean_output = |label: &str, v: &Value| {
        let text = v.to_string();
        for forbidden in
            [hdr_sec, q_sec, basic_sec, leg_sec, terr_sec, wms_sec, rast_sec, svc_sec, s3_sec, "rustgis-login:", "rustgis-s3:", &s3_binding]
        {
            assert!(!text.contains(forbidden), "{label} leaked {forbidden:?} in {text}");
        }
    };

    // User scope checks: capability wrappers are stripped from map.tiles / map.setTiles / raster.info,
    // and raster.info / time.info / map.terrain redact URL secrets unconditionally, while local raster
    // path remains visible to User.
    let user_tiles = s.run("map.tiles", &Value::Null).unwrap();
    assert!(!user_tiles.to_string().contains("rustgis-login:") && !user_tiles.to_string().contains("rustgis-s3:"));
    let user_local_raster = s.run("raster.info", &json!({"layer": "LocalDem"})).unwrap();
    assert_eq!(user_local_raster["source"], local_raster_path);
    let user_url_raster = s.run("raster.info", &json!({"layer": "UrlDem"})).unwrap();
    assert_clean_output("user raster.info url", &user_url_raster);
    let user_s3_raster = s.run("raster.info", &json!({"layer": "S3Dem"})).unwrap();
    assert_clean_output("user raster.info s3", &user_s3_raster);
    assert_eq!(user_s3_raster["source"], "s3://priv-bkt/dem.tif");
    assert_eq!(crate::sources::redact_output("rustgis-s3:malformed-wrapper"), "[address omitted]");
    assert_eq!(crate::sources::redact_output("rustgis-login:malformed-wrapper"), "[address omitted]");
    assert_clean_output("user time.info", &s.run("time.info", &Value::Null).unwrap());
    assert_clean_output("user map.terrain", &s.run("map.terrain", &json!({"exaggeration": 1.5})).unwrap());

    // Service / catalogue fixtures carrying inline credentials:
    let wcs_caps = format!(
        r#"<wcs:Capabilities version="2.0.1" xmlns:wcs="http://www.opengis.net/wcs/2.0" xmlns:ows="http://www.opengis.net/ows/2.0" xmlns:xlink="http://www.w3.org/1999/xlink">
        <ows:OperationsMetadata><ows:Operation name="GetCoverage"><ows:DCP><ows:HTTP><ows:Get xlink:href="https://wcs.example.org/wcs?api_key={svc_sec}&amp;"/></ows:HTTP></ows:DCP></ows:Operation></ows:OperationsMetadata>
        <wcs:Contents><wcs:CoverageSummary><wcs:CoverageId>soc</wcs:CoverageId><ows:Title>Soil</ows:Title>
          <ows:WGS84BoundingBox><ows:LowerCorner>5 49.2</ows:LowerCorner><ows:UpperCorner>5.8 50</ows:UpperCorner></ows:WGS84BoundingBox>
        </wcs:CoverageSummary></wcs:Contents></wcs:Capabilities>"#
    );
    let wcs_describe = r#"<CoverageDescriptions><CoverageDescription><Envelope srsName="http://www.opengis.net/def/crs/EPSG/0/4326" axisLabels="Lat Long">
        <lowerCorner>49.2 5</lowerCorner><upperCorner>50 5.8</upperCorner></Envelope></CoverageDescription></CoverageDescriptions>"#;
    let csw_records = format!(
        r#"<csw:GetRecordsResponse xmlns:csw="http://www.opengis.net/cat/csw/2.0.2" xmlns:dc="http://purl.org/dc/elements/1.1/">
        <csw:SearchResults numberOfRecordsMatched="1" nextRecord="0"><csw:Record><dc:title>Forests</dc:title>
          <dc:URI protocol="OGC:WMS">https://geo.example.org/wms?token={svc_sec}&amp;v=1</dc:URI>
        </csw:Record></csw:SearchResults></csw:GetRecordsResponse>"#
    );
    let ogc_group_doc = json!({
        "collections": [{
            "id": "roads",
            "title": "Roads",
            "links": [{"rel": "items", "type": "application/geo+json", "href": format!("https://sec-h04.example.org/items?api_key={svc_sec}&limit=10")}]
        }]
    })
    .to_string();

    // Non-User scopes: Plugin, Assistant, Agent(Refuse)/Agent(Allow), and Item.
    plugin("plug", &["edit", "network"]);
    let (assistant, _) = assistant_scope(19040);
    let mcp_refuse = agent_scope(AgentAccess::Refuse, "mcp-refuse");
    let mcp_allow = agent_scope(AgentAccess::Allow, "mcp-allow");

    // Effects::NONE commands across Plugin, Assistant, Agent(Refuse), and Item:
    let none_calls: Vec<(&str, Value)> = vec![
        ("map.tiles", Value::Null),
        ("map.setTiles", json!({"name": "QueryTiles", "opacity": 0.9})),
        ("time.info", Value::Null),
        ("raster.info", json!({"layer": "LocalDem"})),
        ("raster.info", json!({"layer": "UrlDem"})),
        ("raster.info", json!({"layer": "S3Dem"})),
        ("identify", json!({"lon": 8.5, "lat": 47.4, "mode": "visible"})),
    ];
    for (cmd, params) in none_calls {
        let plug_v = forward(&mut s, "plug", cmd, params.clone()).unwrap();
        assert_clean_output(&format!("plugin {cmd}"), &plug_v);
        let asst_v = s.run_scoped(assistant.clone(), &Call::command(cmd, params.clone())).unwrap();
        assert_clean_output(&format!("assistant {cmd}"), &asst_v);
        let mcp_v = s.run_scoped(mcp_refuse.clone(), &Call::command(cmd, params.clone())).unwrap();
        assert_clean_output(&format!("mcp {cmd}"), &mcp_v);
        let item_v = s.narrowed(Narrow::Item { kind: "task", name: "item".into() }, |s| s.run(cmd, &params)).unwrap().unwrap();
        assert_clean_output(&format!("item {cmd}"), &item_v);

        if cmd == "raster.info" && params["layer"] == "LocalDem" {
            for (who, v) in [("plugin", &plug_v), ("assistant", &asst_v), ("mcp", &mcp_v), ("item", &item_v)] {
                assert!(v["source"].is_null(), "{who} raster.info leaked local path: {v}");
                assert!(!v.to_string().contains(local_raster_path), "{who}: {v}");
            }
        }
    }

    // Network-bearing commands across Plugin(["network"]), Assistant (approved), and Agent(Allow):
    let net_calls: Vec<(&str, Value)> = vec![
        ("map.terrain", json!({"exaggeration": 1.5})),
        ("identify.featureInfo", json!({"layer": "SecRoads", "lon": 8.5, "lat": 47.4, "capabilities": wms_caps, "request": true})),
        ("service.layers", json!({"url": format!("https://wcs.example.org/wcs?api_key={svc_sec}"), "text": wcs_caps})),
        (
            "service.coverage",
            json!({"url": format!("https://wcs.example.org/wcs?api_key={svc_sec}"), "layer": "soc", "text": wcs_caps, "describe": wcs_describe, "bbox": "full"}),
        ),
        (
            "catalog.search",
            json!({"url": format!("https://cat.example.org/csw?api_key={svc_sec}"), "query": "forest", "text": csw_records}),
        ),
        (
            "service.groupPlan",
            json!({"url": format!("https://sec-h04.example.org/ogc?api_key={svc_sec}"), "type": "ogcapi", "text": ogc_group_doc}),
        ),
    ];
    for (cmd, params) in net_calls {
        let plug_v = forward(&mut s, "plug", cmd, params.clone()).unwrap();
        assert_clean_output(&format!("plugin {cmd}"), &plug_v);

        let call = Call::command(cmd, params.clone());
        let asst_v = match s.review(&assistant, &call) {
            Outcome::NeedsApproval(p) => s.run_permitted(assistant.clone(), p.allow(), &call).unwrap(),
            Outcome::Allowed => s.run_scoped(assistant.clone(), &call).unwrap(),
            Outcome::Refused(e) => panic!("assistant {cmd} refused: {e}"),
        };
        assert_clean_output(&format!("assistant {cmd}"), &asst_v);

        let mcp_v = s.run_scoped(mcp_allow.clone(), &call).unwrap();
        assert_clean_output(&format!("mcp-allow {cmd}"), &mcp_v);
    }

    rustgis_plugins::unload("plug");
}

/// Legacy field recovery is reserved to direct native User dispatch.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn legacy_field_recovery_cannot_be_requested_by_restricted_ingress() {
    use base64::Engine;
    let mut s = world();
    let (_, bytes) = crate::cmd::field::package(&mut s, &json!({"name":"Site","extent":[-180,-85,180,85]})).unwrap();
    let entries = rustgis_data::zip::read(&bytes).unwrap();
    let (_, project) = entries.iter().find(|(name, _)| name.ends_with(".rgis")).unwrap();
    let mut project: Value = serde_json::from_slice(project).unwrap();
    project["format"] = json!(1);
    project.as_object_mut().unwrap().remove("field_origin");
    project.as_object_mut().unwrap().remove("requires");
    let bytes = rustgis_data::zip::write(&[("Site.rgis".into(), serde_json::to_vec(&project).unwrap())]).unwrap();
    let params = json!({"data":base64::engine::general_purpose::STANDARD.encode(bytes),"legacyArea":"Site"});
    let (before, state, depth) = (serde_json::to_value(&s.project).unwrap(), s.state(), s.undo_depth());
    let error =
        s.run_scoped(agent_scope(AgentAccess::Allow, "legacy-recovery"), &Call::command("offline.bringBack", params.clone())).unwrap_err();
    assert!(error.contains("native User"), "{error}");
    let (scope, _) = assistant_scope(7117);
    assert!(s.run_scoped(scope, &Call::command("offline.bringBack", params.clone())).is_err());
    isolate_plugins();
    plugin("legacy-recovery-files", &["edit", "files"]);
    let error = forward(&mut s, "legacy-recovery-files", "offline.bringBack", params.clone()).unwrap_err();
    assert!(error.contains("native User"), "{error}");
    rustgis_plugins::unload("legacy-recovery-files");
    let result =
        s.narrowed(Narrow::Item { kind: "task", name: "legacy recovery".into() }, |s| s.run("offline.bringBack", &params)).unwrap();
    assert!(result.is_err());
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
    assert_eq!((s.state(), s.undo_depth()), (state, depth));
}

/// Protocol document selectors are URLs in actual command results, including restricted ones.
#[test]
fn service_result_document_fields_are_addresses_and_keep_public_query_values() {
    let params = json!({"url":"https://protocol-fields.example/catalog", "type":"ogcapi",
        "text":json!({"collections":[{"id":"roads","title":"Roads","links":[
            {"rel":"tilesets-map","type":"application/json","href":"https://protocol-fields.example/tiles?f=json&style=light"}
        ]}]}).to_string()});
    let mut s = world();
    let native = s.run("service.layers", &params).unwrap();
    let restricted = s.run_scoped(agent_scope(AgentAccess::Allow, "protocol-fields"), &Call::command("service.layers", params)).unwrap();
    for result in [&native, &restricted] {
        let address = result["layers"].as_array().unwrap().iter().find_map(|layer| layer["tilesets"].as_str()).unwrap();
        assert_eq!(address, "https://protocol-fields.example/tiles?f=json&style=light");
    }
    let coverage = r#"<wcs:Capabilities version="2.0.1" xmlns:wcs="http://www.opengis.net/wcs/2.0" xmlns:ows="http://www.opengis.net/ows/2.0" xmlns:xlink="http://www.w3.org/1999/xlink"><ows:OperationsMetadata><ows:Operation name="GetCoverage"><ows:DCP><ows:HTTP><ows:Get xlink:href="https://protocol-fields.example/wcs?style=light&amp;"/></ows:HTTP></ows:DCP></ows:Operation></ows:OperationsMetadata><wcs:Contents><wcs:CoverageSummary><wcs:CoverageId>soil</wcs:CoverageId><ows:Title>Soil</ows:Title></wcs:CoverageSummary></wcs:Contents></wcs:Capabilities>"#;
    let result = s
        .run_scoped(
            agent_scope(AgentAccess::Allow, "protocol-fields-wcs"),
            &Call::command("service.layers", json!({"url":"https://protocol-fields.example/wcs", "text":coverage})),
        )
        .unwrap();
    let describe = result["layers"][0]["offer"]["describe"].as_str().unwrap();
    assert!(describe.starts_with("https://protocol-fields.example/wcs?"), "{describe}");
    assert!(describe.to_ascii_lowercase().contains("request=describecoverage"), "{describe}");
}

#[test]
fn an_agent_url_request_cannot_clear_a_document_restriction() {
    use crate::render::rustgis_tiles::{address::Reach, cache};
    let url = "http://127.0.0.1:1/restricted-agent-url.geojson";
    cache::restrict_to_public(url);
    let mut s = world();
    let scope = agent_scope(AgentAccess::Full, "restricted-url");
    let call = Call::command("layer.addUrl", json!({"url": url, "fromDocument": false}));
    assert!(s.run_scoped(scope, &call).is_err());
    assert_eq!(cache::ceiling_for(url), Reach::Public);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn anonymous_reads_suppress_implicit_s3_and_sign_in_credentials() {
    if isolate_process_test("tests::scopes_and_redaction::anonymous_reads_suppress_implicit_s3_and_sign_in_credentials") {
        return;
    }
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Mutex;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let read_errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let seen_srv = seen.clone();
    let errs_srv = read_errors.clone();
    let stop_srv = stop.clone();
    let server = std::thread::spawn(move || {
        const MAX_HEADER_BYTES: usize = 16 * 1024;
        while let Ok((mut stream, _)) = listener.accept() {
            if stop_srv.load(Ordering::SeqCst) {
                break;
            }
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            let mut complete = false;
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            complete = true;
                            break;
                        }
                        if buf.len() > MAX_HEADER_BYTES {
                            errs_srv
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .push(format!("oversized request headers ({} bytes)", buf.len()));
                            break;
                        }
                    }
                    Err(e) => {
                        errs_srv.lock().unwrap_or_else(|e| e.into_inner()).push(format!("header read failed: {e}"));
                        break;
                    }
                }
            }
            if !complete {
                if !stop_srv.load(Ordering::SeqCst) && errs_srv.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
                    errs_srv.lock().unwrap_or_else(|e| e.into_inner()).push(format!("incomplete request headers ({} bytes)", buf.len()));
                }
                continue;
            }
            let req = String::from_utf8_lossy(&buf).into_owned();
            let first = req.lines().next().unwrap_or("");
            if first.contains("/__stop") {
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                break;
            }
            seen_srv.lock().unwrap_or_else(|e| e.into_inner()).push(req.clone());
            let (status, body) = if first.contains("list-type=2") {
                ("200 OK", "<ListBucketResult><IsTruncated>false</IsTruncated></ListBucketResult>")
            } else if first.contains(".geojson") {
                ("200 OK", r#"{"type":"FeatureCollection","features":[]}"#)
            } else {
                ("404 Not Found", "")
            };
            let resp = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            let _ = stream.write_all(resp.as_bytes());
        }
    });

    let mut s = Session::new(Project::default());
    s.run(
        "s3.connect",
        &json!({
            "name": "priv-anon-test",
            "endpoint": base,
            "buckets": ["priv-bkt-anon"],
            "accessKeyId": "AKIA_SYNTH_ANON",
            "secretAccessKey": "SECRET_SYNTH_ANON"
        }),
    )
    .unwrap();
    s.run(
        "s3.connect",
        &json!({
            "name": "pub-anon-test",
            "endpoint": base,
            "buckets": ["pub-bkt-anon"],
            "anonymous": true
        }),
    )
    .unwrap();

    // Baseline: non-anonymous fetch to the endpoint signs with the active S3 connection's keys.
    s.run("layer.addUrl", &json!({"url": format!("{base}/priv-bkt-anon/baseline.geojson")})).unwrap();
    let baseline = std::mem::take(&mut *seen.lock().unwrap_or_else(|e| e.into_inner()));
    assert!(baseline.iter().any(|r| r.contains("AKIA_SYNTH_ANON")), "baseline request should be signed: {baseline:?}");

    // 1. s3.list under anonymous session must not sign even when another connection shares the endpoint.
    crate::service_logins::anonymously(&mut s, true, |s| {
        s.run("s3.list", &json!({"bucket": "pub-bkt-anon"})).unwrap();
    })
    .unwrap();
    let s3_reqs = std::mem::take(&mut *seen.lock().unwrap_or_else(|e| e.into_inner()));
    assert!(!s3_reqs.is_empty());
    for r in &s3_reqs {
        assert!(!r.contains("AKIA_SYNTH_ANON") && !r.to_ascii_lowercase().contains("authorization:"), "s3.list signed anonymously: {r}");
    }

    // 2. Zarr metadata fetches under anonymous session or explicit anonymous param must not sign.
    crate::service_logins::anonymously(&mut s, true, |s| {
        let _ = s.run("raster.zarrInfo", &json!({"url": format!("{base}/priv-bkt-anon/store.zarr")}));
    })
    .unwrap();
    let zarr_reqs = std::mem::take(&mut *seen.lock().unwrap_or_else(|e| e.into_inner()));
    assert!(!zarr_reqs.is_empty());
    for r in &zarr_reqs {
        assert!(!r.contains("AKIA_SYNTH_ANON") && !r.to_ascii_lowercase().contains("authorization:"), "zarr signed anonymously: {r}");
    }
    let _ = s.run("raster.zarrInfo", &json!({"url": format!("{base}/priv-bkt-anon/explicit-anon.zarr"), "anonymous": true}));
    let explicit_zarr_reqs = std::mem::take(&mut *seen.lock().unwrap_or_else(|e| e.into_inner()));
    assert!(!explicit_zarr_reqs.is_empty());
    for r in &explicit_zarr_reqs {
        assert!(
            !r.contains("AKIA_SYNTH_ANON") && !r.to_ascii_lowercase().contains("authorization:"),
            "zarr explicit anonymous signed: {r}"
        );
    }

    // 2b. Time-following Zarr layers tagged anonymous stay anonymous outside an anonymous scope.
    {
        let mut rl = rustgis_map::raster::RasterLayer::unread_in_place(format!("{base}/priv-bkt-anon/follow.zarr"));
        rl.time_zarr = Some(rustgis_map::raster::ZarrTime {
            store: format!("{base}/priv-bkt-anon/follow.zarr"),
            variable: "v".into(),
            index: vec![],
            dim: "t".into(),
            offset: 0,
            dates: vec![0.0, 86_400_000.0],
            crs: None,
            window: None,
            shown: None,
            read_generation: rustgis_map::raster::next_read_generation(),
        });
        let id = s.map_mut().add_raster("AnonZarr", rl);
        s.map_mut().layer_mut(id).unwrap().anonymous = true;
        crate::cmd::zarr::follow_time_now(&mut s);
        let follow_reqs = std::mem::take(&mut *seen.lock().unwrap_or_else(|e| e.into_inner()));
        assert!(!follow_reqs.is_empty());
        for r in &follow_reqs {
            assert!(
                !r.contains("AKIA_SYNTH_ANON") && !r.to_ascii_lowercase().contains("authorization:"),
                "follow_time signed an anonymous Zarr layer: {r}"
            );
        }
    }

    // 3. layer.addUrl under anonymous session must not carry S3 signing headers.
    crate::service_logins::anonymously(&mut s, true, |s| {
        s.run("layer.addUrl", &json!({"url": format!("{base}/priv-bkt-anon/points.geojson")})).unwrap();
    })
    .unwrap();
    let url_reqs = std::mem::take(&mut *seen.lock().unwrap_or_else(|e| e.into_inner()));
    assert!(!url_reqs.is_empty());
    for r in &url_reqs {
        assert!(
            !r.contains("AKIA_SYNTH_ANON") && !r.to_ascii_lowercase().contains("authorization:"),
            "layer.addUrl signed anonymously: {r}"
        );
    }

    // 3b. Deferred in-place COG reads marked anonymous must not carry S3 signing headers.
    {
        let mut rl =
            rustgis_map::raster::RasterLayer::unread_in_place(format!("{base}/priv-bkt-anon/deferred-cog.tif")).with_anonymous(true);
        let _ = rustgis_map::raster::read_together(&mut [&mut rl], true);
        let cog_reqs = std::mem::take(&mut *seen.lock().unwrap_or_else(|e| e.into_inner()));
        assert!(!cog_reqs.is_empty(), "deferred in-place COG should issue an HTTP request");
        for r in &cog_reqs {
            assert!(
                !r.contains("AKIA_SYNTH_ANON") && !r.to_ascii_lowercase().contains("authorization:"),
                "deferred anonymous COG signed with S3 credentials: {r}"
            );
        }
    }

    // 3b2. The rows of a box of a GRIB record (`"bytes"` with `"bbox"`): signed by default, and not
    // under an anonymous session or with an explicit `"anonymous": true`.
    {
        let grib = |anonymous: Option<bool>| {
            let mut p = json!({"url": format!("{base}/priv-bkt-anon/rec.grib2"), "bytes": [0, 99], "bbox": [0.0, 0.0, 1.0, 1.0]});
            if let Some(a) = anonymous {
                p["anonymous"] = json!(a);
            }
            p
        };
        let _ = s.run("layer.addUrl", &grib(None));
        let signed = std::mem::take(&mut *seen.lock().unwrap_or_else(|e| e.into_inner()));
        assert!(signed.iter().any(|r| r.contains("AKIA_SYNTH_ANON")), "a GRIB rows read should be signed by default: {signed:?}");
        crate::service_logins::anonymously(&mut s, true, |s| {
            let _ = s.run("layer.addUrl", &grib(None));
        })
        .unwrap();
        let _ = s.run("layer.addUrl", &grib(Some(true)));
        let grib_reqs = std::mem::take(&mut *seen.lock().unwrap_or_else(|e| e.into_inner()));
        assert!(grib_reqs.len() >= 2, "both anonymous GRIB rows reads should issue a request: {grib_reqs:?}");
        for r in &grib_reqs {
            assert!(
                !r.contains("AKIA_SYNTH_ANON") && !r.to_ascii_lowercase().contains("authorization:"),
                "an anonymous GRIB rows read signed with S3 credentials: {r}"
            );
        }
    }

    // 3b3. A cloud-optimised GeoTIFF's window the app reads off the frame (a plugin's command,
    // queued with `"anonymous": true`): signed without the flag, not with it.
    {
        let window = |anonymous: bool| {
            let p = json!({"url": format!("{base}/priv-bkt-anon/window-{anonymous}.tif"), "bbox": [0.0, 0.0, 1.0, 1.0], "anonymous": anonymous});
            let asked = crate::cmd::layer::window_asked(&s, &p).unwrap();
            let _ = crate::cmd::layer::read_cog_window(&asked);
            std::mem::take(&mut *seen.lock().unwrap_or_else(|e| e.into_inner()))
        };
        let signed = window(false);
        assert!(signed.iter().any(|r| r.contains("AKIA_SYNTH_ANON")), "a window read should be signed by default: {signed:?}");
        let queued = window(true);
        assert!(!queued.is_empty(), "the anonymous window read should issue a request");
        for r in &queued {
            assert!(
                !r.contains("AKIA_SYNTH_ANON") && !r.to_ascii_lowercase().contains("authorization:"),
                "a queued anonymous window read signed with S3 credentials: {r}"
            );
        }
    }

    // 3c. Non-in-place anonymous S3 raster reload must pass rustgis-anonymous: to fetch_whole
    // so s3::prepare never signs with an active S3 connection.
    {
        let captured: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let cap_cb = captured.clone();
        rustgis_data::source::remote::set_fetcher(move |url, _want, done| {
            cap_cb.lock().unwrap_or_else(|e| e.into_inner()).push(url.to_string());
            done(Err(rustgis_data::source::remote::Failed::Other("captured".into())));
        });
        let mut rl = rustgis_map::raster::RasterLayer::unread_in_place("s3://priv-bkt-anon/whole-reload.tif").with_anonymous(true);
        rl.in_place = false;
        rl.reload().unwrap();
        let urls = captured.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(urls.as_slice(), ["rustgis-anonymous:s3://priv-bkt-anon/whole-reload.tif"]);
        let prep = crate::render::rustgis_tiles::s3::prepare(&urls[0]).unwrap();
        assert!(!prep.signed && prep.anonymous && prep.headers.is_empty(), "{prep:?}");
    }

    // 4. request_params strips rustgis-s3: capability wrappers under anonymous mode.
    let wrapped = rustgis_data::s3_address::bind("0123456789abcdef", "https://s3.example.org", "s3://priv-bkt-anon/key.geojson").unwrap();
    let p = json!({"url": wrapped});
    let stripped =
        crate::service_logins::anonymously(&mut s, true, |s| crate::service_logins::request_params(s, &p).unwrap().into_owned()).unwrap();
    assert_eq!(stripped["url"], "s3://priv-bkt-anon/key.geojson");

    stop.store(true, Ordering::SeqCst);
    let _ = std::net::TcpStream::connect(addr);
    let _ = server.join();
    let errs = read_errors.lock().unwrap_or_else(|e| e.into_inner());
    assert!(errs.is_empty(), "mock HTTP server saw incomplete or failed header reads: {errs:?}");
    let _ = s.run("s3.disconnect", &json!({"name": "priv-anon-test"}));
    let _ = s.run("s3.disconnect", &json!({"name": "pub-anon-test"}));
}

#[test]
fn map_set_tiles_legend_requires_network_and_preserves_existing_tile_layers() {
    let mut s = Session::new(Project::default());
    let spec = s.registry.get("map.setTiles").unwrap();
    for legend in [
        json!("https://tiles.example.org/legend.png"),
        json!(["https://tiles.example.org/legend.png"]),
        json!([{"url": "https://tiles.example.org/legend.png"}]),
    ] {
        let effects = command_effects(spec, &json!({"name": "Base", "legend": legend}));
        assert!(effects.contains(Effect::Network), "map.setTiles with legend must declare Network: {legend}");
    }
    for clearing in [json!(null), json!(""), json!([])] {
        let effects = command_effects(spec, &json!({"name": "Base", "legend": clearing}));
        assert!(!effects.contains(Effect::Network), "clearing legend must not require Network: {clearing}");
    }

    s.run(
        "map.addTiles",
        &json!({"url": "https://tiles.example.org/{z}/{x}/{y}.png", "name": "Base", "legend": "https://tiles.example.org/orig.png"}),
    )
    .unwrap();
    isolate_plugins();
    plugin("plug-no-net-legend", &["edit"]);
    let err =
        forward(&mut s, "plug-no-net-legend", "map.setTiles", json!({"name": "Base", "legend": "https://tiles.example.org/legend.png"}))
            .unwrap_err();
    assert!(err.contains("network"), "{err}");
    assert_eq!(s.map().tiles.len(), 1, "existing tile layer must be preserved");
    assert_eq!(s.map().tiles[0].name, "Base");
    assert_eq!(s.map().tiles[0].legends.len(), 1);
    assert_eq!(s.map().tiles[0].legends[0].url, "https://tiles.example.org/orig.png");

    // Clearing an existing legend remains allowed for an edit-only plugin.
    forward(&mut s, "plug-no-net-legend", "map.setTiles", json!({"name": "Base", "legend": null})).unwrap();
    assert_eq!(s.map().tiles.len(), 1);
    assert!(s.map().tiles[0].legends.is_empty());
    rustgis_plugins::unload("plug-no-net-legend");
}

#[test]
fn plugin_address_hold_scans_nested_legend_urls_and_bounds_work() {
    use crate::render::rustgis_tiles::{address::Reach, cache};
    let mut s = Session::new(Project::default());
    s.run("map.addTiles", &json!({"url": "https://tiles.example.org/{z}/{x}/{y}.png", "name": "Base"})).unwrap();
    isolate_plugins();
    plugin("plug-net-nested", &["edit", "network"]);

    for legend in [
        json!(["http://127.0.0.1:8080/secret.png"]),
        json!([{"url": "http://127.0.0.1:8080/secret.png"}]),
        json!({"url": "http://127.0.0.1:8080/secret.png"}),
    ] {
        let err = forward(
            &mut s,
            "plug-net-nested",
            "map.addTiles",
            json!({"url": "https://tiles.example.org/{z}/{x}/{y}.png", "name": "New", "legend": legend}),
        )
        .unwrap_err();
        assert!(err.contains("this computer or the local network"), "{err}");

        let err = forward(&mut s, "plug-net-nested", "map.setTiles", json!({"name": "Base", "legend": legend})).unwrap_err();
        assert!(err.contains("this computer or the local network"), "{err}");
    }

    // Public nested legend is accepted and restricted to public reach.
    let public_legend = "https://nested-legend-check.example.org/l.png";
    forward(&mut s, "plug-net-nested", "map.setTiles", json!({"name": "Base", "legend": [{"url": public_legend}]})).unwrap();
    assert_eq!(cache::ceiling_for(public_legend), Reach::Public);

    // Large numeric, coordinate-pair, and non-address object/ID arrays pass while still scanning strings inside.
    let mut coords: Vec<Value> = (0..5000).map(|i| json!([f64::from(i) * 0.01, f64::from(i) * -0.01])).collect();
    forward(
        &mut s,
        "plug-net-nested",
        "map.setTiles",
        json!({"name": "Base", "legend": [{"url": public_legend}], "extra": coords.clone()}),
    )
    .unwrap();
    let mut features: Vec<Value> = (0..5000).map(|i| json!({"id": format!("feat-{i}"), "name": "parcel"})).collect();
    forward(
        &mut s,
        "plug-net-nested",
        "map.setTiles",
        json!({"name": "Base", "legend": [{"url": public_legend}], "features": features.clone()}),
    )
    .unwrap();
    coords.push(json!([0.0, "http://127.0.0.1:8080/hidden.png"]));
    let err =
        forward(&mut s, "plug-net-nested", "map.addTiles", json!({"url": "https://tiles.example.org/{z}/{x}/{y}.png", "extra": coords}))
            .unwrap_err();
    assert!(err.contains("this computer or the local network"), "{err}");
    features.push(json!({"id": "hidden", "href": "http://127.0.0.1:8080/hidden-feat.png"}));
    let err = forward(
        &mut s,
        "plug-net-nested",
        "map.addTiles",
        json!({"url": "https://tiles.example.org/{z}/{x}/{y}.png", "features": features}),
    )
    .unwrap_err();
    assert!(err.contains("this computer or the local network"), "{err}");

    // Exceeding the web-address cap fails closed rather than skipping remaining addresses.
    let mut pad: Vec<Value> = (0..4100).map(|i| json!(format!("https://tiles.example.org/{i}.png"))).collect();
    pad.push(json!("http://127.0.0.1:8080/hidden.png"));
    let err = forward(&mut s, "plug-net-nested", "map.addTiles", json!({"url": "https://tiles.example.org/{z}/{x}/{y}.png", "extra": pad}))
        .unwrap_err();
    assert!(err.contains("too complex"), "{err}");

    rustgis_plugins::unload("plug-net-nested");
}

#[test]
fn durable_save_scrubs_structured_tile_legends_and_mysql_mssql_addresses() {
    use crate::project::{Task, TaskStep};

    let leg1 = fixture_marker("leg1");
    let leg2 = fixture_marker("leg2");
    let leg3 = fixture_marker("leg3");
    let leg4 = fixture_marker("leg4");
    let my_pw = fixture_marker("mypw");
    let ma_pw = fixture_marker("mapw");
    let ms_pw = fixture_marker("mspw");

    let mut s = Session::new(Project::default());
    s.project.tasks.push(Task {
        name: "TileAndDb".into(),
        description: String::new(),
        steps: vec![
            TaskStep {
                title: "Add tiles".into(),
                instructions: String::new(),
                command: "map.addTiles".into(),
                params: json!({
                    "url": "https://tiles.example.org/{z}/{x}/{y}.png",
                    "legend": [
                        {"url": format!("https://user:{leg1}@tiles.example.org/l1.png?token={leg2}"), "minScale": 1000},
                        format!("https://tiles.example.org/l2.png?api_key={leg3}")
                    ]
                }),
            },
            TaskStep {
                title: "Set legend".into(),
                instructions: String::new(),
                command: "map.setTiles".into(),
                params: json!({
                    "name": "Base",
                    "legend": {"url": format!("https://tiles.example.org/l3.png?token={leg4}")}
                }),
            },
            TaskStep {
                title: "Db links".into(),
                instructions: String::new(),
                command: "info.databaseTables".into(),
                params: json!({
                    "target": format!("mysql://ann:{my_pw}@db.example.org:3306/gis"),
                    "secondary": format!("mariadb://ann:{ma_pw}@db.example.org:3306/gis"),
                    "archive": format!("mssql://ann:{ms_pw}@db.example.org:1433/gis")
                }),
            },
        ],
    });

    let (saved, _) = s.project.saved_text(None).unwrap();
    for secret in [&leg1, &leg2, &leg3, &leg4, &my_pw, &ma_pw, &ms_pw] {
        assert!(!saved.contains(secret.as_str()), "saved project leaked {secret}: {saved}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn project_log_scrubs_active_logins_and_s3_wrappers() {
    if isolate_process_test("tests::scopes_and_redaction::project_log_scrubs_active_logins_and_s3_wrappers") {
        return;
    }
    let active_secret = fixture_marker("projlog_active");
    let s3_tok = fixture_marker("projlog_s3tok");
    let mut s = Session::new(Project::default());
    s.database_logins.set_store(None);
    let conn = s
        .run(
            "connection.new",
            &json!({"kind": "wms", "address": "https://log-scrub.example.org/wms", "auth": "header", "keyName": "X-Key"}),
        )
        .unwrap();
    s.run("connection.login", &json!({"id": conn["id"], "apiKey": active_secret})).unwrap();

    let wrapped = format!("rustgis-s3:0123456789abcdef:22:https://s3.example.org:https://s3.example.org/b/k?token={s3_tok}");
    let logged = crate::log_params(&json!({
        "note": format!("server rejected {active_secret}"),
        "url": wrapped,
    }))
    .into_log_value()
    .to_string();
    assert!(!logged.contains(&active_secret), "log_params leaked active login: {logged}");
    assert!(!logged.contains("rustgis-s3:"), "log_params leaked s3 wrapper: {logged}");
    assert!(!logged.contains(&s3_tok), "log_params leaked wrapped query token: {logged}");

    // An active login spanning LOG_PARAMS_BYTES (4096) in params must be scrubbed before clipping.
    let param_pad = "p".repeat(crate::project_log::LOG_PARAMS_BYTES - 8);
    let clipped_param = crate::log_params(&json!({
        "note": format!("{param_pad}{active_secret}tail"),
    }))
    .into_log_value()
    .to_string();
    assert!(!clipped_param.contains(&active_secret), "clipped log_params leaked active login: {clipped_param}");
    assert!(!clipped_param.contains(&active_secret[..8]), "clipped log_params leaked active login prefix: {clipped_param}");

    // Deeply nested containers (depth >= 8) must omit contents so active logins (including ones
    // with quotes or backslashes that JSON escaping would alter) and S3 wrappers cannot survive.
    let quoted_secret = format!("pa\"ss\\word_{}", fixture_marker("deep_quoted"));
    let conn2 = s
        .run(
            "connection.new",
            &json!({"kind": "wms", "address": "https://log-scrub-quoted.example.org/wms", "auth": "header", "keyName": "X-Key"}),
        )
        .unwrap();
    s.run("connection.login", &json!({"id": conn2["id"], "apiKey": quoted_secret})).unwrap();

    let mut deep = json!({ format!("k-{active_secret}"): format!("{active_secret} {quoted_secret} {wrapped}") });
    for _ in 0..10 {
        deep = json!({"nested": [deep]});
    }
    let deep_logged = crate::log_params(&deep).into_log_value().to_string();
    let escaped_quoted = serde_json::to_string(&quoted_secret).unwrap();
    let escaped_inner = &escaped_quoted[1..escaped_quoted.len() - 1];
    assert!(!deep_logged.contains(&active_secret), "deep log_params leaked active login: {deep_logged}");
    assert!(!deep_logged.contains(&quoted_secret), "deep log_params leaked quoted login: {deep_logged}");
    assert!(!deep_logged.contains(escaped_inner), "deep log_params leaked JSON-escaped quoted login: {deep_logged}");
    assert!(!deep_logged.contains("rustgis-s3:"), "deep log_params leaked s3 wrapper: {deep_logged}");
    assert!(!deep_logged.contains(&s3_tok), "deep log_params leaked wrapped token: {deep_logged}");
    // Two field names alike once the login is taken out: a marker, not one parameter dropped.
    let placeholder = crate::render::rustgis_tiles::logins::scrub(&active_secret);
    let alike =
        crate::log_params(&json!({"opts": {format!("k-{active_secret}"): 1, format!("k-{placeholder}"): 2}})).into_log_value().to_string();
    assert!(alike.contains("field names alike"), "colliding scrubbed keys must be said: {alike}");

    // A document inside text (JSON in a note or script, read out after the clip) is scrubbed too:
    // only a document passed as a parameter itself is left whole for its size.
    let inner_doc = format!("{{\"pad\": \"{}\", \"key\": \"{quoted_secret}\"}}", "x".repeat(300));
    let outer = serde_json::to_string(&json!({"doc": inner_doc})).unwrap();
    let in_text = crate::log_params(&json!({"note": format!("ran {outer}")})).into_log_value().to_string();
    assert!(!in_text.contains(&quoted_secret), "a document in text leaked a login: {in_text}");
    assert!(!in_text.contains(escaped_inner), "a document in text leaked a JSON-escaped login: {in_text}");
    let (kept_deep, partial) = crate::project_log::kept_and_partial(&deep);
    assert!(partial, "deeply nested omitted container must mark params partial: {kept_deep}");

    // Failed command errors recorded in the session log must also scrub active logins and wrappers.
    assert!(
        s.run("layer.rename", &json!({"layer": format!("missing {active_secret} {wrapped}")})).is_err(),
        "renaming a missing layer must fail to exercise error logging"
    );
    let entry = s.log.entries().last().unwrap();
    let err = entry.error.as_deref().unwrap_or("");
    assert!(!err.contains(&active_secret), "session log error leaked active login: {err}");
    assert!(!err.contains("rustgis-s3:"), "session log error leaked s3 wrapper: {err}");
    assert!(!err.contains(&s3_tok), "session log error leaked wrapped token: {err}");

    // An active login spanning the error clip boundary must be scrubbed before truncation.
    let pad = "a".repeat(1985);
    assert!(
        s.run("layer.rename", &json!({"layer": format!("{pad}{active_secret}tail")})).is_err(),
        "renaming a missing padded layer must fail to exercise clipped error logging"
    );
    let entry = s.log.entries().last().unwrap();
    let clipped_err = entry.error.as_deref().unwrap_or("");
    assert!(!clipped_err.contains(&active_secret), "clipped error leaked active login: {clipped_err}");
    assert!(!clipped_err.contains(&active_secret[..8]), "clipped error leaked active login prefix: {clipped_err}");
}

/// A project's anonymous raster layer read whole again as the project is checked (not read in
/// place) is fetched anonymously: the layer's flag reaches its raster before the read, as the
/// raster doesn't save it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn project_repair_reloads_an_anonymous_raster_anonymously() {
    if isolate_process_test("tests::scopes_and_redaction::project_repair_reloads_an_anonymous_raster_anonymously") {
        return;
    }
    use std::sync::Mutex;
    let captured: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let cap_cb = captured.clone();
    rustgis_data::source::remote::set_fetcher(move |url, _want, done| {
        cap_cb.lock().unwrap_or_else(|e| e.into_inner()).push(url.to_string());
        done(Err(rustgis_data::source::remote::Failed::Other("captured".into())));
    });
    let address =
        rustgis_data::login_address::bind("0123456789abcdef", "https://repair.example.org", "https://repair.example.org/dem.tif").unwrap();
    let mut rl = rustgis_map::raster::RasterLayer::unread_in_place(address.clone());
    rl.in_place = false;
    assert!(!rl.anonymous);
    let mut layer = rustgis_map::Layer::new_raster(1, "DEM", rl);
    layer.anonymous = true;
    let mut p = Project::default();
    p.maps[0].layers.push(layer);
    let _ = p.normalize_after("while testing", false);
    let urls = captured.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(urls, [format!("rustgis-anonymous:{address}")], "the reload was not anonymous");
}

/// Two field names alike in their first 200 characters, cut to them for the log, keep the first
/// and say how many were left out, not dropping one without a word.
#[test]
fn project_log_says_fields_left_out_whose_names_are_alike_once_cut() {
    let stem = "f".repeat(200);
    let logged = crate::log_params(&json!({ format!("{stem}a"): 1, format!("{stem}b"): 2, "short": 3 })).into_log_value().to_string();
    assert!(logged.contains("1 field(s) left out"), "{logged}");
    assert!(logged.contains("\"short\":3"), "{logged}");
    let clean = crate::log_params(&json!({ "a": 1, "b": 2 })).into_log_value().to_string();
    assert!(!clean.contains("left out"), "{clean}");
}

/// An S3 capability wrapper that a long parameter is cut through before it is scrubbed leaks
/// nothing: cut in its header, the rest is redacted; cut in its address, what is kept is the plain
/// address's start, whose named query secrets are taken out after.
#[test]
fn project_log_scrubs_an_s3_wrapper_cut_before_scrubbing() {
    let secret = fixture_marker("cut_wrapper_token");
    let address = format!("https://s3.example.org/b/k.tif?token={secret}&pad={}", "x".repeat(5000));
    let wrapped = rustgis_data::s3_address::bind("0123456789abcdef", "https://s3.example.org", &address).unwrap();
    for lead in [0, 4300] {
        let note = format!("{}{wrapped}", "word ".repeat(lead / 5));
        let logged = crate::log_params(&json!({ "note": note })).into_log_value().to_string();
        assert!(!logged.contains(&secret), "a cut S3 wrapper's token reached the log: {logged}");
        assert!(!logged.contains("rustgis-s3:"), "a cut S3 wrapper reached the log: {logged}");
    }
}

/// A login far longer than the fixed margin a parameter is cut to before it is scrubbed (a
/// bearer token or API key has no length cap) is still taken out whole where it crosses the bound
/// the log keeps, in a text and in a field name.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn project_log_scrubs_a_long_login_across_the_clip() {
    if isolate_process_test("tests::scopes_and_redaction::project_log_scrubs_a_long_login_across_the_clip") {
        return;
    }
    let mut s = Session::new(Project::default());
    s.database_logins.set_store(None);
    let conn = s
        .run(
            "connection.new",
            &json!({"kind": "wms", "address": "https://long-login.example.org/wms", "auth": "header", "keyName": "X-Key"}),
        )
        .unwrap();
    // 4,000 characters (an API key may be up to 4,096 bytes).
    let long_secret: String = (0..4000).map(|i| char::from(b'A' + u8::try_from(i % 26).unwrap_or(0))).collect();
    s.run("connection.login", &json!({"id": conn["id"], "apiKey": long_secret})).unwrap();

    // Starts at character 400, inside the 512 characters a long text keeps, and ends past
    // 4,096 + 256, where a text was cut before it was scrubbed.
    let pad = "word ".repeat(80);
    let logged = crate::log_params(&json!({"note": format!("{pad}{long_secret}tail")})).into_log_value().to_string();
    assert!(logged.contains("word word"), "the text was not kept: {logged}");
    assert!(!logged.contains(&long_secret[..32]), "a long login crossing the clip reached the log: {logged}");

    // A field name, cut at 200 characters, the same way.
    let key = format!("{}{}", "k".repeat(150), &long_secret[..1000]);
    s.run("connection.login", &json!({"id": conn["id"], "apiKey": &long_secret[..1000]})).unwrap();
    let logged = crate::log_params(&json!({ key: 1 })).into_log_value().to_string();
    assert!(!logged.contains(&long_secret[..32]), "a long login crossing a field name's cut reached the log: {logged}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn earthdata_status_guards_keychain_restore_by_scope_and_opt_in() {
    if isolate_process_test("tests::scopes_and_redaction::earthdata_status_guards_keychain_restore_by_scope_and_opt_in") {
        return;
    }
    use crate::render::rustgis_tiles::earthdata;
    use rustgis_data::secrets::{MemorySecrets, Secret, SecretStore};

    let store = Arc::new(MemorySecrets::new());
    store.save(earthdata::ACCOUNT, &Secret::new("synthetic-earthdata-keychain-token")).unwrap();
    earthdata::set_token(None).unwrap();
    earthdata::set_secret_store(Some(store));
    assert!(!earthdata::has_token());

    let mut s = Session::new(Project::default());
    assert!(!s.saved_secrets_opted_in);

    // Non-opted-in native user session must not restore from keychain.
    let st = s.run("earthdata.status", &json!({})).unwrap();
    assert_eq!(st["token"], json!(false));
    assert!(!earthdata::has_token());

    // Plugin, agent, and assistant scopes must never restore from keychain even if opted in.
    s.saved_secrets_opted_in = true;
    isolate_plugins();
    plugin("plug-earthdata-ro", &["edit", "network", "files"]);
    let st = forward(&mut s, "plug-earthdata-ro", "earthdata.status", json!({})).unwrap();
    assert_eq!(st["token"], json!(false));
    assert!(!earthdata::has_token());
    rustgis_plugins::unload("plug-earthdata-ro");

    let st = s.run_scoped(agent_scope(AgentAccess::Allow, "ed-ro"), &Call::command("earthdata.status", json!({}))).unwrap();
    assert_eq!(st["token"], json!(false));
    assert!(!earthdata::has_token());

    let (asst, _) = assistant_scope(7711);
    let st = s.run_scoped(asst, &Call::command("earthdata.status", json!({}))).unwrap();
    assert_eq!(st["token"], json!(false));
    assert!(!earthdata::has_token());

    // Opted-in native user session DOES restore from keychain.
    let st = s.run("earthdata.status", &json!({})).unwrap();
    assert_eq!(st["token"], json!(true));
    assert!(earthdata::has_token());

    let _ = earthdata::logout();
    earthdata::set_secret_store(None);
}

#[test]
fn relief_preset_saves_and_removals_require_reserved() {
    let mut s = Session::new(Project::default());
    let spec = *s.registry.get("raster.saveReliefPreset").unwrap();
    assert!(!command_effects(&spec, &json!({})).contains(Effect::Reserved), "nothing asked, nothing written");
    for mutation in [json!({"save": "Mine"}), json!({"remove": "Mine"})] {
        assert!(command_effects(&spec, &mutation).contains(Effect::Reserved), "expected Reserved for {mutation}");
        assert!(
            s.run_scoped(agent_scope(AgentAccess::Allow, "relief-agent"), &Call::command("raster.saveReliefPreset", mutation.clone()))
                .is_err()
        );
        let (asst, _) = assistant_scope(7714);
        assert!(matches!(s.review(&asst, &Call::command("raster.saveReliefPreset", mutation)), Outcome::NeedsApproval(_)));
    }
}

#[test]
fn layout_arrangement_mutations_require_reserved_while_listing_is_read_only() {
    let mut s = Session::new(Project::default());
    let spec = s.registry.get("layout.arrangement").unwrap();
    assert!(!command_effects(spec, &json!({})).contains(Effect::Reserved));
    for mutation in [json!({"save": "Atlas", "arrangement": "classic"}), json!({"remove": "Atlas"}), json!({"favourite": "mirrored"})] {
        assert!(command_effects(spec, &mutation).contains(Effect::Reserved), "expected Reserved for {mutation}");
    }

    isolate_plugins();
    plugin("plug-layout-arr", &["edit", "files", "network"]);
    // Listing stays allowed.
    forward(&mut s, "plug-layout-arr", "layout.arrangement", json!({})).unwrap();
    // Mutating global preferences is denied for plugins.
    for mutation in [json!({"save": "Atlas", "arrangement": "classic"}), json!({"remove": "Atlas"}), json!({"favourite": "mirrored"})] {
        assert!(forward(&mut s, "plug-layout-arr", "layout.arrangement", mutation.clone()).is_err(), "{mutation}");
        assert!(
            s.run_scoped(agent_scope(AgentAccess::Allow, "arr-agent"), &Call::command("layout.arrangement", mutation.clone())).is_err()
        );
        let (asst, _) = assistant_scope(7712);
        assert!(matches!(s.review(&asst, &Call::command("layout.arrangement", mutation)), Outcome::NeedsApproval(_)));
    }
    let (asst, _) = assistant_scope(7713);
    assert!(matches!(s.review(&asst, &Call::command("layout.arrangement", json!({}))), Outcome::Allowed));
    rustgis_plugins::unload("plug-layout-arr");
}

#[test]
fn plugins_cannot_run_database_or_sql_commands() {
    let mut s = Session::new(Project::default());
    isolate_plugins();
    plugin("plug-db-blocked", &["edit", "files", "network"]);
    // Commands without a pre-condition reach policy::decide directly through Bridge::command.
    for (cmd, params) in [
        ("pg.discardEdits", json!({})),
        ("info.databaseTables", json!({"database": "/tmp/a.duckdb"})),
        ("layer.addDatabase", json!({"database": "/tmp/a.duckdb"})),
        ("sql.query", json!({"sql": "SELECT 1"})),
        ("sql.schema", json!({"database": "/tmp/a.duckdb"})),
        ("layer.addSql", json!({"sql": "SELECT ST_Point(0, 0) AS g"})),
    ] {
        let err = forward(&mut s, "plug-db-blocked", cmd, params).unwrap_err();
        assert!(err.contains("databases or run SQL"), "{cmd}: unexpected error: {err}");
    }
    // Commands with `.when(need_connection)` are also explicitly denied by policy authorization for plugins.
    #[cfg(not(target_arch = "wasm32"))]
    {
        let pkg =
            rustgis_plugins::Package::from_zip(&rustgis_plugins::testing::package("plug-db-blocked-auth", &["edit", "files", "network"]))
                .unwrap();
        let loaded = rustgis_plugins::load(pkg, "test").unwrap();
        for (cmd, params) in [("pg.tables", json!({})), ("pg.addLayer", json!({"table": "public.roads"}))] {
            let err = s.as_session_plugin(loaded.clone(), |s| s.authorize(cmd, &params)).unwrap().err().expect("expected refusal");
            assert!(err.contains("databases or run SQL"), "{cmd}: unexpected refusal: {err}");
        }
        rustgis_plugins::unload("plug-db-blocked-auth");
    }
    rustgis_plugins::unload("plug-db-blocked");
}
