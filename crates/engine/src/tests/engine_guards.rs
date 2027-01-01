//! Regression tests for policy, credential-resolution, reach, handoff, format-version, and
//! feature-limit guards in `rustgis-engine`.

use super::*;
use crate::policy::{AgentAccess, Call, Effects, Outcome, Revocation, Scope};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

struct Live(AtomicBool);
impl Revocation for Live {
    fn allows(&self, _: Effects) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

fn assistant_scope(id: u64) -> Scope {
    Scope::assistant(id, Arc::new(Live(AtomicBool::new(true))))
}

fn agent_scope(access: AgentAccess, label: &str) -> Scope {
    Scope::agent(access, false, label, None, Arc::new(Live(AtomicBool::new(true))))
}

/// A counting secret store for verifying that non-reserved scopes never read saved credentials.
#[cfg(not(target_arch = "wasm32"))]
struct CountingSecrets {
    inner: rustgis_data::secrets::MemorySecrets,
    loads: AtomicUsize,
}

#[cfg(not(target_arch = "wasm32"))]
impl CountingSecrets {
    fn new() -> Self {
        Self { inner: rustgis_data::secrets::MemorySecrets::new(), loads: AtomicUsize::new(0) }
    }

    fn loads(&self) -> usize {
        self.loads.load(Ordering::SeqCst)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl rustgis_data::secrets::SecretStore for CountingSecrets {
    fn save(&self, account: &str, value: &rustgis_data::secrets::Secret) -> Result<(), rustgis_data::secrets::SecretError> {
        self.inner.save(account, value)
    }

    fn load(&self, account: &str) -> Result<Option<rustgis_data::secrets::Secret>, rustgis_data::secrets::SecretError> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        self.inner.load(account)
    }

    fn delete(&self, account: &str) -> Result<(), rustgis_data::secrets::SecretError> {
        self.inner.delete(account)
    }
}

/// Fix 1: `s3.list` with a `bucket` must not attach a signed session S3 connection when the active
/// scope does not allow reserved authority (Assistant or Agent).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn s3_list_by_bucket_does_not_attach_reserved_credentials_for_agent_or_assistant() {
    if isolate_process_test("tests::engine_guards::s3_list_by_bucket_does_not_attach_reserved_credentials_for_agent_or_assistant") {
        return;
    }
    let (base, seen) = serve_s3();
    let bucket = "s3-test-bucket";
    let mut s = Session::new(Project::default());
    s.run(
        "s3.connect",
        &json!({
            "name": "signed-local",
            "endpoint": base,
            "buckets": [bucket],
            "accessKeyId": "fixture-id-0001",
            "secretAccessKey": "fixture-secret-0001"
        }),
    )
    .unwrap();

    // Baseline: User scope attaches the signed connection and reaches the local endpoint.
    let listed = s.run("s3.list", &json!({"bucket": bucket})).unwrap();
    assert_eq!(listed["bucket"], bucket);
    assert!(!seen.lock().unwrap().is_empty(), "user listing should reach the signed endpoint");
    seen.lock().unwrap().clear();

    // Agent (Allow) scope has Network but not Reserved: the listing it would send is anonymous and
    // never goes to the signed endpoint (checked on the address, so no request leaves the test).
    let agent = agent_scope(AgentAccess::Allow, "s3-agent");
    let agent_url = s.with_scope(agent, |s| crate::cmd::s3::bucket_list_url(s, bucket, "", None, None)).unwrap().unwrap();
    assert!(crate::render::rustgis_tiles::s3::split_anonymous(&agent_url).1, "agent listing must be anonymous: {agent_url}");
    assert!(!agent_url.contains(base.as_str()), "agent listing must not go to the signed endpoint: {agent_url}");

    // Assistant approved for Network (not Reserved) must also not attach the signed connection.
    let assistant = assistant_scope(29001);
    let asst_url = s.with_scope(assistant.clone(), |s| crate::cmd::s3::bucket_list_url(s, bucket, "", None, None)).unwrap().unwrap();
    assert!(crate::render::rustgis_tiles::s3::split_anonymous(&asst_url).1, "assistant listing must be anonymous: {asst_url}");
    assert!(!asst_url.contains(base.as_str()), "assistant listing must not go to the signed endpoint: {asst_url}");
    assert!(seen.lock().unwrap().is_empty(), "no scoped listing may reach the signed endpoint");

    // Implicit AWS connection (no custom endpoint): non-reserved scopes must wrap the list URL as
    // anonymous so transport `s3::prepare` / `signer_for` never signs it with the implicit bucket
    // credentials either.
    use crate::render::rustgis_tiles::s3;
    let aws_bucket = "aws-signed-guard-bucket";
    s.run(
        "s3.connect",
        &json!({
            "name": "signed-aws-implicit",
            "buckets": [aws_bucket],
            "accessKeyId": "fixture-aws-id",
            "secretAccessKey": "fixture-aws-secret"
        }),
    )
    .unwrap();
    let user_url = crate::cmd::s3::bucket_list_url(&s, aws_bucket, "", None, None).unwrap();
    let user_prep = s3::prepare(&user_url).unwrap();
    assert!(user_prep.signed, "user scope should sign implicit AWS bucket listing");

    let agent = agent_scope(AgentAccess::Allow, "s3-aws-agent");
    let agent_url = s.with_scope(agent, |s| crate::cmd::s3::bucket_list_url(s, aws_bucket, "", None, None)).unwrap().unwrap();
    assert!(s3::split_anonymous(&agent_url).1, "agent list URL must be marked anonymous: {agent_url}");
    let agent_prep = s3::prepare(&agent_url).unwrap();
    assert!(!agent_prep.signed && agent_prep.anonymous && agent_prep.headers.is_empty(), "agent list URL must not be signed");

    let asst_url = s.with_scope(assistant, |s| crate::cmd::s3::bucket_list_url(s, aws_bucket, "", None, None)).unwrap().unwrap();
    assert!(s3::split_anonymous(&asst_url).1, "assistant list URL must be marked anonymous: {asst_url}");
    let asst_prep = s3::prepare(&asst_url).unwrap();
    assert!(!asst_prep.signed && asst_prep.anonymous && asst_prep.headers.is_empty(), "assistant list URL must not be signed");

    let _ = s.run("s3.disconnect", &json!({"name": "signed-aws-implicit"}));
    let _ = s.run("s3.disconnect", &json!({"name": "signed-local"}));
}

/// #3299: a URL read from a scope without Reserved never goes out signed with the session's
/// implicit connections, whichever command reads it; the user's own reads still do.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn url_reads_from_unreserved_scopes_are_never_signed_with_implicit_connections() {
    if isolate_process_test("tests::engine_guards::url_reads_from_unreserved_scopes_are_never_signed_with_implicit_connections") {
        return;
    }
    let (base, seen) = serve_s3();
    let mut s = Session::new(Project::default());
    s.run(
        "s3.connect",
        &json!({
            "name": "signed-local",
            "endpoint": base,
            "buckets": ["s3-test-bucket"],
            "accessKeyId": "fixture-id-0001",
            "secretAccessKey": "fixture-secret-0001"
        }),
    )
    .unwrap();
    let signed = |seen: &std::sync::Mutex<Vec<String>>| {
        let mut seen = seen.lock().unwrap();
        let asked: Vec<String> = seen.drain(..).map(|r| r.to_ascii_lowercase()).collect();
        assert!(asked.iter().any(|r| r.contains("/s3-test-bucket/data/places.geojson")), "the object was never asked for: {asked:?}");
        asked.iter().any(|r| r.contains("authorization:") || r.contains("x-amz-"))
    };
    let url = json!({"url": format!("{base}/s3-test-bucket/data/places.geojson")});

    // The user's own read is signed.
    s.run("layer.addUrl", &url).unwrap();
    assert!(signed(&seen), "the user's read should be signed");

    // An agent (Allow) has Network but not Reserved: its read is not signed. (An `s3://` address
    // would be read from AWS itself: the unit test in `rustgis-tiles` checks that form.)
    let agent = agent_scope(AgentAccess::Allow, "s3-read-agent");
    s.with_scope(agent, |s| s.run("layer.addUrl", &url)).unwrap().unwrap();
    assert!(!signed(&seen), "an agent's read must not be signed");
    // So is an Assistant approved for Network.
    let assistant = assistant_scope(29002);
    let call = Call::command("layer.addUrl", url.clone());
    match s.review(&assistant, &call) {
        Outcome::NeedsApproval(plan) => s.run_permitted(assistant, plan.allow(), &call).unwrap(),
        Outcome::Allowed => s.run_scoped(assistant, &call).unwrap(),
        Outcome::Refused(e) => panic!("the assistant was refused: {e}"),
    };
    assert!(!signed(&seen), "an assistant's read must not be signed");

    let _ = s.run("s3.disconnect", &json!({"name": "signed-local"}));
}

/// #3299: an approved script is orchestration, not authority: its command that may use connections
/// signs, and its command that may not stays unsigned, in the same script.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_approved_script_signs_only_the_commands_approved_for_connections() {
    if isolate_process_test("tests::engine_guards::an_approved_script_signs_only_the_commands_approved_for_connections") {
        return;
    }
    let (base, seen) = serve_s3();
    let mut s = Session::new(Project::default());
    s.run(
        "s3.connect",
        &json!({
            "name": "signed-local",
            "endpoint": base,
            "buckets": ["s3-test-bucket"],
            "accessKeyId": "fixture-id-0001",
            "secretAccessKey": "fixture-secret-0001"
        }),
    )
    .unwrap();
    let script = format!(
        "s3.list {}\nlayer.addUrl {}",
        json!({"connection": "signed-local", "bucket": "s3-test-bucket"}),
        json!({"url": format!("{base}/s3-test-bucket/data/places.geojson")})
    );
    // A session's first scoped read is cancelled by the policy generation it hasn't synced yet
    // (not what this test is about): one throwaway read first, as the app's first command is.
    let warm = assistant_scope(29004);
    let listing = Call::command("s3.list", json!({"connection": "signed-local", "bucket": "s3-test-bucket"}));
    if let Outcome::NeedsApproval(plan) = s.review(&warm, &listing) {
        let _ = s.run_permitted(warm, plan.allow(), &listing);
    }
    seen.lock().unwrap().clear();
    let assistant = assistant_scope(29003);
    let call = Call::script(&script);
    match s.review(&assistant, &call) {
        Outcome::NeedsApproval(plan) => s.run_permitted(assistant, plan.allow(), &call).unwrap(),
        Outcome::Allowed => s.run_scoped(assistant, &call).unwrap(),
        Outcome::Refused(e) => panic!("the script was refused: {e}"),
    };
    let asked: Vec<String> = seen.lock().unwrap().iter().map(|r| r.to_ascii_lowercase()).collect();
    let signed = |path: &str| asked.iter().find(|r| r.contains(path)).map(|r| r.contains("authorization:"));
    assert_eq!(signed("list-type=2"), Some(true), "the approved listing signs: {asked:?}");
    assert_eq!(signed("/data/places.geojson"), Some(false), "the read that may not use connections stays unsigned: {asked:?}");
    let _ = s.run("s3.disconnect", &json!({"name": "signed-local"}));
}

/// Review fix: `open_peer_text(Peer::Embedder, ...)` runs under `Scope::peer()` and must never
/// load remembered database or S3 credentials from the secret store.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn peer_embedder_open_peer_text_never_loads_remembered_credentials() {
    if isolate_process_test("tests::engine_guards::peer_embedder_open_peer_text_never_loads_remembered_credentials") {
        return;
    }
    use rustgis_data::{Dataset, Field, FieldType, GeometryType};
    use rustgis_map::Layer;
    use rustgis_map::source::{PostgisOrigin, SourceLayer};

    let store = Arc::new(CountingSecrets::new());
    let mut setup = Session::new(Project::default());
    setup.database_logins.set_store(Some(store.clone()));

    let pg_addr = "postgresql://reader@127.0.0.1:1/embedder_db";
    let pg_id = setup.run("connection.new", &json!({"kind": "postgres", "name": "EmbedderPg", "address": pg_addr})).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    setup.run("connection.login", &json!({"id": pg_id, "password": "fixture-embedder-pw", "remember": true})).unwrap();

    let s3_id = setup
        .run(
            "connection.new",
            &json!({
                "kind": "s3",
                "name": "EmbedderS3",
                "address": "http://127.0.0.1:9",
                "options": {"credentials": "keys", "buckets": "embedder-bucket", "region": "us-east-1"}
            }),
        )
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    setup
        .run(
            "connection.login",
            &json!({
                "id": s3_id,
                "accessKeyId": "fixture-embedder-key",
                "secretAccessKey": "fixture-embedder-secret",
                "remember": true
            }),
        )
        .unwrap();
    let _ = setup.run("s3.disconnect", &json!({"name": "EmbedderS3"}));

    let definitions = setup.connections.to_json();
    crate::cmd::connections::clear_active();
    let mut s = Session::new(Project::default());
    s.database_logins.set_store(Some(store.clone()));
    s.connections = crate::connections::Connections::from_json(&definitions);

    let mut incoming = Project::default();
    let mut pg_layer = Layer::new(1, Dataset::new("EmbedderPgLayer", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]));
    let mut pg_src = SourceLayer::default();
    pg_src.postgis = Some(PostgisOrigin {
        database: pg_addr.into(),
        table: "public.parcels".into(),
        crs: None,
        family: Some(rustgis_data::source::Family::Points),
    });
    pg_layer.source = Some(pg_src);
    incoming.map_mut().add_layer(pg_layer);

    let mut s3_layer = Layer::new(2, Dataset::new("EmbedderS3Layer", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]));
    let mut s3_src = SourceLayer::default();
    s3_src.path = Some(rustgis_data::s3_address::bind("", "http://127.0.0.1:9", "s3://embedder-bucket/data.fgb").unwrap());
    s3_layer.source = Some(s3_src);
    incoming.map_mut().add_layer(s3_layer);

    let incoming_json = serde_json::to_string(&incoming).unwrap();
    let loads_before = store.loads();
    let report = s.open_peer_text(crate::Peer::Embedder, &incoming_json).unwrap();
    assert_eq!(report.reconnect, 1, "incoming database layer must require reconnect");
    assert_eq!(store.loads(), loads_before, "Peer::Embedder must not load remembered credentials");
    assert!(s.database_logins.activations().is_empty(), "Peer::Embedder must not activate DB logins");
    assert!(s.s3_binding(&s3_id).is_none(), "Peer::Embedder must not bind saved S3 logins");
}

/// Fix 2: `connection_logins::resolve` and `s3_connections::resolve_project_s3` must not resolve
/// saved keychain credentials when running under a non-reserved scope.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn non_reserved_scopes_do_not_auto_resolve_saved_keychain_logins() {
    if isolate_process_test("tests::engine_guards::non_reserved_scopes_do_not_auto_resolve_saved_keychain_logins") {
        return;
    }
    use crate::render::rustgis_tiles::s3;
    use rustgis_data::{Dataset, Field, FieldType, GeometryType};
    use rustgis_map::Layer;
    use rustgis_map::source::{PostgisOrigin, SourceLayer};

    let store = Arc::new(CountingSecrets::new());
    let mut s = Session::new(Project::default());
    s.database_logins.set_store(Some(store.clone()));

    // Set up a saved S3 connection with remembered credentials, then clear its runtime binding.
    let s3_id = s
        .run(
            "connection.new",
            &json!({
                "kind": "s3",
                "name": "SavedBucketS3",
                "address": "http://127.0.0.1:9",
                "options": {"credentials": "keys", "buckets": "guarded-bucket", "region": "us-east-1"}
            }),
        )
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    s.run(
        "connection.login",
        &json!({
            "id": s3_id,
            "accessKeyId": "fixture-s3-key",
            "secretAccessKey": "fixture-s3-secret",
            "remember": true
        }),
    )
    .unwrap();
    let _ = s.run("s3.disconnect", &json!({"name": "SavedBucketS3"}));

    // Set up a saved PostGIS connection with a remembered password.
    let pg_addr = "postgresql://reader@127.0.0.1:1/guarded_db";
    let pg_id = s.run("connection.new", &json!({"kind": "postgres", "name": "SavedPg", "address": pg_addr})).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    s.run("connection.login", &json!({"id": pg_id, "password": "fixture-pg-pw", "remember": true})).unwrap();

    // Open a cold session with the saved connection definitions and shared secret store so neither
    // connection has an in-memory session login yet.
    let definitions = s.connections.to_json();
    crate::cmd::connections::clear_active();
    let mut s = Session::new(Project::default());
    s.database_logins.set_store(Some(store.clone()));
    s.connections = crate::connections::Connections::from_json(&definitions);

    // Build a layer file referencing the saved S3 bucket.
    let mut s3_layer = Layer::new(1, Dataset::new("S3Guard", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]));
    let mut s3_src = SourceLayer::default();
    s3_src.path = Some(rustgis_data::s3_address::bind("", "http://127.0.0.1:9", "s3://guarded-bucket/data.fgb").unwrap());
    s3_layer.source = Some(s3_src);
    let s3_lyr_text = serde_json::to_string(&s3_layer).unwrap();

    // Build a layer file referencing the saved PostGIS database.
    let mut pg_layer = Layer::new(2, Dataset::new("PgGuard", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]));
    let mut pg_src = SourceLayer::default();
    pg_src.postgis = Some(PostgisOrigin {
        database: pg_addr.into(),
        table: "public.parcels".into(),
        crs: None,
        family: Some(rustgis_data::source::Family::Points),
    });
    pg_layer.source = Some(pg_src);
    let pg_lyr_text = serde_json::to_string(&pg_layer).unwrap();

    let loads_before = store.loads();
    let agent = agent_scope(AgentAccess::Allow, "import-agent");

    s.run_scoped(agent.clone(), &Call::command("layer.addLayerFile", json!({"text": s3_lyr_text}))).unwrap();
    assert_eq!(store.loads(), loads_before, "non-reserved scope must not load saved S3 credentials");
    assert!(s.s3_binding(&s3_id).is_none(), "non-reserved scope must not bind saved S3 credentials");
    // The bucket waits for the user's choice instead, and says so.
    assert!(
        s.s3_pending.iter().any(|p| p.bucket == "guarded-bucket" && p.candidates == vec![s3_id.clone()]),
        "non-reserved scope must leave the bucket for the user's choice: {:?}",
        s.s3_pending
    );
    assert!(s.notices_since(0).iter().any(|n| n.text.starts_with("1 S3 bucket(s)") && n.text.contains("Choose S3 connection")));

    s.run_scoped(agent, &Call::command("layer.addLayerFile", json!({"text": pg_lyr_text}))).unwrap();
    assert_eq!(store.loads(), loads_before, "non-reserved scope must not load saved DB credentials");
    let (_, pg_key) = crate::connections::database_key(pg_addr).unwrap();
    assert!(s.database_logins.activations().iter().all(|(k, _)| k != &pg_key), "DB credentials must not activate");

    // Sanity check: User scope does consult the saved credential store on both S3 and DB resolution
    // (as when the project opens again, with no choice pending).
    s.s3_pending.clear();
    crate::s3_connections::resolve_project_s3(&mut s);
    let loads_after_s3 = store.loads();
    assert!(loads_after_s3 > loads_before, "user scope should resolve saved S3 credentials");
    crate::cmd::connections::resolve_project(&mut s);
    assert!(store.loads() > loads_after_s3, "user scope should resolve saved DB credentials");
    let _ = s3::disconnect("SavedBucketS3");
}

/// Fix 3: `Session::file_reach` returns `Reach::Public` whenever `plugin_held()` is true, even
/// when reading from a `path`, and plugin commands without `Effect::Network` remain held to public.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn held_plugin_file_reach_stays_public_even_for_path() {
    use crate::render::rustgis_tiles::{address::Reach, cache};
    use rustgis_data::{Dataset, Field, FieldType, GeometryType};
    use rustgis_map::Layer;
    use rustgis_map::source::SourceLayer;

    let mut s = Session::new(Project::default());
    isolate_plugins();
    let plug_id = "eng-file-reach-held";
    plugin(plug_id, &["edit", "files"]);

    // User scope and Agent scope with a path remain Reach::Local; Agent with text is Reach::Public.
    let path_p = json!({"path": "/tmp/example.rgislyr"});
    let text_p = json!({"text": "{}"});
    assert_eq!(s.file_reach(&path_p), Reach::Local);
    let agent = agent_scope(AgentAccess::Allow, "reach-agent");
    assert_eq!(s.with_scope(agent.clone(), |s| s.file_reach(&path_p)).unwrap(), Reach::Local);
    assert_eq!(s.with_scope(agent, |s| s.file_reach(&text_p)).unwrap(), Reach::Public);

    // Held plugin scope must return Reach::Public even when given a "path".
    let loaded = rustgis_plugins::get(plug_id).unwrap();
    let plug_reach = s.as_session_plugin(loaded, |s| s.file_reach(&path_p)).unwrap();
    assert_eq!(plug_reach, Reach::Public, "held plugin file_reach must be Reach::Public for path");

    // End-to-end: a held plugin importing a .rgislyr from disk holds its local URL to Reach::Public
    // and never connects to a local listener during the Effect::Files-only command.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let local_url = format!("http://{}/plugin-path-guard/data.fgb", listener.local_addr().unwrap());
    cache::allow_named(&local_url);

    let mut lyr = Layer::new(1, Dataset::new("LocalFromPath", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]));
    let mut src = SourceLayer::default();
    src.path = Some(local_url.clone());
    lyr.source = Some(src);

    let dir = std::env::temp_dir().join(format!("rustgis-plugin-reach-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lyr_path = dir.join("local.rgislyr");
    std::fs::write(&lyr_path, serde_json::to_vec(&lyr).unwrap()).unwrap();

    forward(&mut s, plug_id, "layer.addLayerFile", json!({"path": lyr_path.display().to_string()})).unwrap();
    assert_eq!(cache::ceiling_for(&local_url), Reach::Public, "URL named by plugin-opened path must be held to public");
    assert_eq!(
        listener.accept().map(|_| ()).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock,
        "local listener must not be contacted by plugin file import"
    );

    let _ = std::fs::remove_dir_all(&dir);
    rustgis_plugins::unload(plug_id);
}

/// Fix 4: `Kind::Peer` denies `Effect::Files`, `project.openText` skips identical-save secret
/// restore for non-user scopes, and `project.fromTemplate` declares its `text` document role.
#[test]
fn peer_scope_refuses_files_and_open_text_skips_restore_for_non_user_and_template_marks_text_role() {
    use rustgis_data::{Dataset, Field, FieldType, GeometryType};
    use rustgis_map::Layer;

    let mut s = Session::new(Project::default());

    // 1. Kind::Peer denies Effect::Files commands (project.open, project.fromTemplate),
    // while still permitting Effect::Replaces without Files (project.openText).
    assert!(matches!(s.review(&Scope::peer(), &Call::command("project.open", json!({"path": "never.rgis"}))), Outcome::Refused(_)));
    assert!(matches!(
        s.review(&Scope::peer(), &Call::command("project.fromTemplate", json!({"path": "never.rgistemplate"}))),
        Outcome::Refused(_)
    ));
    assert!(s.run_scoped(Scope::peer(), &Call::command("project.open", json!({"path": "never.rgis"}))).is_err());
    assert!(s.run_scoped(Scope::peer(), &Call::command("project.fromTemplate", json!({"path": "never.rgistemplate"}))).is_err());
    assert!(matches!(s.review(&Scope::peer(), &Call::command("project.openText", json!({"text": "{}"}))), Outcome::Allowed));

    // 2. project.openText must never trigger durable::restore for non-user scopes.
    let secret = "RGSYNTH_open_text_guard_secret";
    let mut ds = Dataset::new("SecretLayer", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
    ds.source = Some(format!("https://guard.invalid/data.geojson?token={secret}"));
    let mut orig = Session::new(Project::default());
    orig.map_mut().add_layer(Layer::new(1, ds));
    let (saved, report) = orig.project.saved_text(None).unwrap();
    assert!(report.layer_addresses() > 0);
    assert!(!saved.contains(secret));

    // User scope restores from the identical-save cache.
    let mut by_user = Session::new(Project::default());
    by_user.run("project.openText", &json!({"text": saved})).unwrap();
    assert!(serde_json::to_string(&by_user.project).unwrap().contains(secret), "user scope baseline should restore live secret");

    // Non-user scopes (Agent and Peer) must never restore the live secret.
    let mut by_agent = Session::new(Project::default());
    let agent = agent_scope(AgentAccess::Allow, "open-text-agent");
    by_agent.run_scoped(agent, &Call::command("project.openText", json!({"text": saved}))).unwrap();
    assert!(!serde_json::to_string(&by_agent.project).unwrap().contains(secret), "agent scope project.openText must not restore secrets");

    let mut by_peer = Session::new(Project::default());
    by_peer.run_scoped(Scope::peer(), &Call::command("project.openText", json!({"text": saved}))).unwrap();
    assert!(!serde_json::to_string(&by_peer.project).unwrap().contains(secret), "peer scope project.openText must not restore secrets");

    // 3. project.fromTemplate declares ParamRole for "text" as Document::Project.
    let spec = s.registry.get("project.fromTemplate").unwrap();
    assert!(
        spec.roles.unwrap().contains(&crate::ParamRole { key: "text", role: crate::Role::Document(crate::Document::Project) }),
        "project.fromTemplate must declare text as Document::Project"
    );
}

/// Fix 5: Non-user scopes (Agent, Plugin) cannot consume internal `"ran"` handoffs from
/// `s.work.downloaded`, `s.work.trend_results`, or `s.work.sql_results`, leaving pending entries intact.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn non_user_scopes_cannot_consume_internal_ran_handoffs() {
    let mut s = Session::new(Project::default());
    isolate_plugins();
    let plug_id = "eng-ran-guard";
    plugin(plug_id, &["edit", "network", "files"]);

    let geojson = br##"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[0,0]},"properties":{"color":"#ff0000"}}]}"##.to_vec();
    let emb_id = 9101u64;
    let zarr_id = 9102u64;
    s.work.downloaded.push((emb_id, geojson.into()));
    s.work.downloaded.push((zarr_id, vec![1, 2, 3, 4].into()));
    let trend_id = crate::cmd::cube::land(&mut s, Vec::new(), 4);
    let sql_id = 9103u64;
    let sql_out = rustgis_data::source::duckdb::Output::default();
    s.work.sql_results.push((sql_id, "SELECT 1".into(), None, sql_out));

    let agent = agent_scope(AgentAccess::Allow, "ran-agent");

    // embeddings.add with "ran"
    let emb_p = json!({"dataset": "earth-index", "ran": emb_id});
    let err = s.run_scoped(agent.clone(), &Call::command("embeddings.add", emb_p.clone())).unwrap_err();
    assert!(err.contains("reserved for the app"), "embeddings.add agent: {err}");
    let err = forward(&mut s, plug_id, "embeddings.add", emb_p).unwrap_err();
    assert!(err.contains("reserved for the app"), "embeddings.add plugin: {err}");
    assert!(s.work.downloaded.iter().any(|(d, _)| *d == emb_id), "embeddings downloaded entry must remain intact");

    // layer.addZarr with "ran"
    let zarr_p = json!({"path": temp_path("store.zarr"), "ran": zarr_id});
    let err = s.run_scoped(agent.clone(), &Call::command("layer.addZarr", zarr_p.clone())).unwrap_err();
    assert!(err.contains("reserved for the app"), "layer.addZarr agent: {err}");
    let err = forward(&mut s, plug_id, "layer.addZarr", zarr_p).unwrap_err();
    assert!(err.contains("reserved for the app"), "layer.addZarr plugin: {err}");
    assert!(s.work.downloaded.iter().any(|(d, _)| *d == zarr_id), "zarr downloaded entry must remain intact");

    // cube.trend with "ran"
    let trend_p = json!({"ran": trend_id});
    let err = s.run_scoped(agent.clone(), &Call::command("cube.trend", trend_p.clone())).unwrap_err();
    assert!(err.contains("reserved for the app"), "cube.trend agent: {err}");
    let err = forward(&mut s, plug_id, "cube.trend", trend_p).unwrap_err();
    assert!(err.contains("reserved for the app"), "cube.trend plugin: {err}");
    assert!(s.work.trend_results.iter().any(|(k, ..)| *k == trend_id), "trend_results entry must remain intact");

    // cube.reduce with "ran" (a summary the web app read, #3883)
    let reduce_id = crate::cmd::cube::land_for(&mut s, "cube.reduce", Vec::new(), 4);
    let reduce_p = json!({"ran": reduce_id});
    let err = s.run_scoped(agent.clone(), &Call::command("cube.reduce", reduce_p.clone())).unwrap_err();
    assert!(err.contains("reserved for the app"), "cube.reduce agent: {err}");
    let err = forward(&mut s, plug_id, "cube.reduce", reduce_p).unwrap_err();
    assert!(err.contains("reserved for the app"), "cube.reduce plugin: {err}");
    assert!(s.work.trend_results.iter().any(|(k, ..)| *k == reduce_id), "the summary's entry must remain intact");

    // layer.addSql with "ran"
    let sql_p = json!({"sql": "SELECT 1", "ran": sql_id});
    let err = s.run_scoped(agent, &Call::command("layer.addSql", sql_p.clone())).unwrap_err();
    assert!(err.contains("reserved for the app"), "layer.addSql agent: {err}");
    // A plugin is refused SQL before the handoff is looked at.
    let err = forward(&mut s, plug_id, "layer.addSql", sql_p).unwrap_err();
    assert!(err.contains("plugins can't access databases or run SQL"), "layer.addSql plugin: {err}");
    assert!(s.work.sql_results.iter().any(|(k, ..)| *k == sql_id), "sql_results entry must remain intact");

    rustgis_plugins::unload(plug_id);
}

/// Fix 6: `share.webMap` and `share.locator` emit a counted notice when features are omitted past
/// the 200,000-feature limit, and emit no limit notice for clean inputs below the limit.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn web_map_and_locator_notify_when_feature_limit_is_reached() {
    use rustgis_data::{Dataset, Feature, Field, FieldType, Geometry, GeometryType, Value as AttrValue};
    use rustgis_geom::Coord;
    use rustgis_map::Layer;

    let make_session = |count: usize| -> Session {
        let mut ds = Dataset::new("Places", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds.features.edit_rows(|rows| {
            rows.reserve(count);
        });
        for i in 0..count {
            ds.features.push_row(Feature::new(
                i as u64 + 1,
                Some(Geometry::Point(Coord::new(0.0, 0.0))),
                vec![AttrValue::Text("p".into())],
            ));
        }
        let mut s = Session::new(Project::default());
        s.map_mut().add_layer(Layer::new(1, ds));
        s
    };

    let dir = std::env::temp_dir().join(format!("rustgis-share-limit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // Clean input below limit: no limit notice.
    let mut clean = make_session(3);
    let mark = clean.notice_mark();
    clean.run("share.webMap", &json!({"path": dir.join("clean.html").display().to_string()})).unwrap();
    assert!(
        clean.notices_since(mark).iter().all(|n| !n.text.contains("feature limit")),
        "clean webMap must not emit limit notice: {:?}",
        clean.notices_since(mark)
    );
    let mark = clean.notice_mark();
    clean.run("share.locator", &json!({"layer": "Places", "path": dir.join("clean.rgisloc").display().to_string()})).unwrap();
    assert!(
        clean.notices_since(mark).iter().all(|n| !n.text.contains("feature limit")),
        "clean locator must not emit limit notice: {:?}",
        clean.notices_since(mark)
    );

    // Input past MAX_FEATURES (200,000): emits one counted notice for each.
    let mut big = make_session(200_002);
    let mark = big.notice_mark();
    big.run("share.webMap", &json!({"path": dir.join("big.html").display().to_string()})).unwrap();
    let web_notices: Vec<String> = big.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(
        web_notices.iter().any(|n| n.contains("2 feature(s) left out of the web map") && n.contains("200000")),
        "webMap must emit counted limit notice: {web_notices:?}"
    );

    // Rows the locator would leave out anyway (no geometry, an empty one, a point with a NaN
    // coordinate) aren't counted as cut by the limit.
    let places = &mut big.map_mut().layers[0].dataset;
    let nan = Some(Geometry::Point(Coord::new(f64::NAN, 1.0)));
    for (id, geometry) in [(300_001, None), (300_002, Some(Geometry::MultiPoint(Vec::new()))), (300_003, nan)] {
        places.features.push_row(Feature::new(id, geometry, vec![AttrValue::Text("p".into())]));
    }
    let mark = big.notice_mark();
    big.run("share.locator", &json!({"layer": "Places", "path": dir.join("big.rgisloc").display().to_string()})).unwrap();
    let loc_notices: Vec<String> = big.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(
        loc_notices.iter().any(|n| n.contains("2 feature(s) left out of the locator") && n.contains("200000")),
        "locator must emit counted limit notice: {loc_notices:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// A notebook and a presentation saved on their own list what an older reader would lose, and
/// nothing when there is nothing (#2008).
#[test]
fn saved_notebooks_and_presentations_list_what_they_require() {
    let mut s = Session::new(Project::default());
    let file = |s: &mut Session, kind: &str| -> Value {
        serde_json::from_slice(&crate::cmd::items::item_bytes(s, kind, &json!({})).unwrap().1).unwrap()
    };
    s.run("notebook.new", &json!({"name": "N"})).unwrap();
    s.run("presentation.new", &json!({"name": "P", "title": "Plain"})).unwrap();
    for kind in ["notebook", "presentation"] {
        let plain = file(&mut s, kind);
        assert!(plain.get("requires").is_none() && plain.get("format").is_none(), "{plain}");
    }
    s.project.notebooks[0].cells.push(crate::cmd::notebook::Cell {
        kind: crate::cmd::notebook::CellKind::Code,
        source: r#"layout.update {"id": 1, "text": "{count:Cities}"}"#.into(),
        output: None,
        error: false,
        jupyter: None,
        ran: None,
    });
    let map = s.map().name.clone();
    s.project.presentations[0].pages[0].title = "{count:Cities}".into();
    s.project.presentations[0].pages[0].kind =
        rustgis_map::presentation::PageKind::Map { map, center: rustgis_geom::Coord { x: 0.0, y: 0.0 }, width_m: 1e6 };
    for (kind, open) in [("notebook", "notebook.open"), ("presentation", "presentation.import")] {
        let saved = file(&mut s, kind);
        assert_eq!(saved["requires"], json!(["layout-text-statistics"]), "{kind}");
        s.run(open, &json!({"text": saved.to_string()})).unwrap();
    }
}

/// Fix 7: All five document readers refuse future `format` / unknown `requires`, and
/// `notebook.open` refuses future Jupyter `nbformat` major versions.
#[test]
fn future_format_and_nbformat_files_are_refused() {
    use base64::Engine;

    let mut s = Session::new(Project::default());
    let future_format = json!({"format": 99, "requires": ["future-feature"]}).to_string();
    let future_requires = json!({"format": 1, "requires": ["future-feature"]}).to_string();

    for payload in [&future_format, &future_requires] {
        for cmd in ["presentation.import", "report.open", "notebook.open", "bookmark.import"] {
            let err = s.run(cmd, &json!({"text": payload})).unwrap_err();
            assert!(
                err.contains("newer RustGIS") || err.contains("future-feature"),
                "{cmd} should refuse future format/requires, got: {err}"
            );
        }
        let dl_zip = rustgis_data::zip::write(&[("model.json".into(), payload.as_bytes().to_vec())]).unwrap();
        let dl_b64 = base64::engine::general_purpose::STANDARD.encode(dl_zip);
        let err = s.run("dl.import", &json!({"data": dl_b64})).unwrap_err();
        assert!(
            err.contains("newer RustGIS") || err.contains("future-feature"),
            "dl.import should refuse future format/requires, got: {err}"
        );
    }

    // So do a colour ramp file and a locator, and a deep learning package by its own version.
    let dir = std::env::temp_dir().join(format!("rustgis-newer-files-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("newer.rgisloc").display().to_string();
    for payload in [&future_format, &future_requires] {
        std::fs::write(&path, payload).unwrap();
        for (cmd, p) in [("ramp.add", json!({"text": payload})), ("locator.find", json!({"locator": path, "text": "a"}))] {
            let err = s.run(cmd, &p).unwrap_err();
            assert!(err.contains("newer RustGIS") || err.contains("future-feature"), "{cmd}: {err}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    let package = |about: Value| {
        let entries = [("model.json".into(), b"{}".to_vec()), ("package.json".into(), about.to_string().into_bytes())];
        json!({"data": base64::engine::general_purpose::STANDARD.encode(rustgis_data::zip::write(&entries).unwrap())})
    };
    for version in [json!(2), json!("2"), json!(1.5)] {
        let err = s.run("dl.import", &package(json!({"version": version}))).unwrap_err();
        assert!(err.contains(&format!("has version {version}")), "{err}");
    }
    // The version written, and none, get as far as the model.
    for about in [json!({"version": 1}), json!({})] {
        let err = s.run("dl.import", &package(about)).unwrap_err();
        assert!(err.contains("not a deep learning package"), "{err}");
    }

    // Jupyter nbformat > 4 must be refused rather than silently downgraded to 4.
    let nb5 = json!({"nbformat": 5, "cells": []}).to_string();
    let err = s.run("notebook.open", &json!({"text": nb5})).unwrap_err();
    assert!(err.contains("nbformat 5"), "notebook.open must refuse nbformat 5, got: {err}");

    // Valid nbformat 4 still opens cleanly.
    let nb4 = json!({"nbformat": 4, "cells": []}).to_string();
    s.run("notebook.open", &json!({"text": nb4})).unwrap();
}

/// Fix 8: Generated-import refusal for `map.import` names "a map file", not "a GeoLibre project".
#[test]
fn map_import_generated_refusal_mentions_map_file() {
    let s = Session::new(Project::default());
    let assistant = assistant_scope(29008);

    match s.review(&assistant, &Call::command("map.import", json!({"path": temp_path("example.rgismap")}))) {
        Outcome::Refused(msg) => {
            assert!(msg.contains("a map file"), "expected map file message, got: {msg}");
            assert!(!msg.contains("GeoLibre"), "must not falsely mention GeoLibre: {msg}");
        }
        other => panic!("expected Refused for map.import, got: {}", outcome_name(&other)),
    }
    match s.review(&assistant, &Call::command("project.importQgis", json!({"path": temp_path("example.qgs")}))) {
        Outcome::Refused(msg) => assert!(msg.contains("QGIS"), "{msg}"),
        other => panic!("expected Refused for project.importQgis, got: {}", outcome_name(&other)),
    }
    match s.review(&assistant, &Call::command("project.importGeolibre", json!({"path": temp_path("example.geolibre.json")}))) {
        Outcome::Refused(msg) => assert!(msg.contains("GeoLibre"), "{msg}"),
        other => panic!("expected Refused for project.importGeolibre, got: {}", outcome_name(&other)),
    }
}

fn outcome_name(o: &Outcome) -> &'static str {
    match o {
        Outcome::Allowed => "Allowed",
        Outcome::NeedsApproval(_) => "NeedsApproval",
        Outcome::Refused(_) => "Refused",
    }
}

/// A peer's project text never logs in to a saved service connection by itself: its layers ask
/// for the login instead, while the user's own open logs in as before.
#[test]
fn peer_text_asks_for_a_service_login_instead_of_using_it() {
    let origin = "https://peer-service.example.org";
    let mut s = Session::new(Project::default());
    let id = s
        .run("connection.new", &json!({"kind": "wmts", "address": format!("{origin}/wmts"), "auth": "header", "keyName": "X-Key"}))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    s.run("connection.login", &json!({"id": id, "apiKey": "peer-sentinel-1"})).unwrap();
    let mut p = Project::default();
    let mut t = rustgis_map::TileLayer::new("Secured", rustgis_map::TileKind::Raster, format!("{origin}/tiles/{{z}}/{{x}}/{{y}}.png"));
    t.connection = id.clone();
    p.map_mut().tiles.push(t);
    let text = serde_json::to_string(&p).unwrap();
    let header = |s: &Session| {
        s.map().tiles.first().and_then(|t| crate::render::rustgis_tiles::logins::apply(&t.url).ok().flatten()).and_then(|a| a.header)
    };

    s.open_peer_text(crate::Peer::Embedder, &text).unwrap();
    assert!(header(&s).is_none(), "peer text must not carry the saved service login");
    let requests = s.run("connection.list", &Value::Null).unwrap()["loginRequests"].clone();
    assert_eq!(requests[0]["reason"], "password", "the layer asks for the login: {requests}");

    s.run("project.openText", &json!({"text": text})).unwrap();
    assert_eq!(header(&s).map(|(_, v)| v).as_deref(), Some("peer-sentinel-1"), "the user's own open logs in");
}

/// Buckets no saved connection reads are said in one notice with their count, not one per bucket.
#[test]
fn s3_buckets_without_a_saved_connection_are_said_once() {
    use rustgis_data::{Dataset, Field, FieldType, GeometryType};
    use rustgis_map::Layer;
    use rustgis_map::source::SourceLayer;

    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    crate::s3_connections::resolve_project_s3(&mut s);
    assert!(
        !s.notices_since(mark).iter().any(|n| n.text.contains("no saved connection reads")),
        "a project without S3 sources says nothing"
    );

    let buckets = ["unread-a", "unread-a", "unread-b", "unread-c", "unread-d", "unread-e", "unread-f", "unread-g"];
    for (i, bucket) in (1u32..).zip(buckets) {
        let mut layer =
            Layer::new(i, Dataset::new(format!("S3Unread{i}"), GeometryType::Point, vec![Field::new("id", FieldType::Integer)]));
        let mut src = SourceLayer::default();
        src.path = Some(rustgis_data::s3_address::bind("", "http://127.0.0.1:9", &format!("s3://{bucket}/data.fgb")).unwrap());
        layer.source = Some(src);
        s.project.map_mut().add_layer(layer);
    }
    let mark = s.notice_mark();
    crate::s3_connections::resolve_project_s3(&mut s);
    let said: Vec<_> =
        s.notices_since(mark).iter().filter(|n| n.text.contains("no saved connection reads")).map(|n| n.text.clone()).collect();
    assert_eq!(said.len(), 1, "one notice for every unread bucket: {said:?}");
    let text = said.first().unwrap();
    assert!(text.starts_with("8 source(s) read 7 S3 bucket(s)"), "{text}");
    assert!(text.contains("at http://127.0.0.1:9 and 2 more"), "{text}");
}

/// A layer that can't be given in longitude/latitude still fails the web map once an earlier layer
/// has used up the feature limit, rather than being counted as left out by the limit.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn web_map_past_the_feature_limit_still_refuses_a_layer_it_cannot_place() {
    use rustgis_data::{Dataset, Feature, Field, FieldType, Geometry, GeometryType, Value as AttrValue};
    use rustgis_geom::Coord;
    use rustgis_map::Layer;

    let point = |id: u64| Feature::new(id, Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![AttrValue::Text("p".into())]);
    let mut big = Dataset::new("Many", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    big.features.edit_rows(|rows| {
        rows.reserve(200_001);
    });
    for id in 1..=200_001 {
        big.features.push_row(point(id));
    }
    let mut odd = Dataset::new("Unplaceable", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    odd.features.push_row(point(1));
    let mut saved = serde_json::to_value(&odd).unwrap();
    saved["held_in"] = json!({"Epsg": 1});
    let odd: Dataset = serde_json::from_value(saved).unwrap();
    assert!(odd.lonlat_conversion().is_err(), "the fixture's system must not convert");

    let mut s = Session::new(Project::default());
    // The big layer comes first on the page and uses up the limit.
    s.map_mut().add_layer(Layer::new(1, big));
    s.map_mut().add_layer(Layer::new(2, odd));
    let dir = std::env::temp_dir().join(format!("rustgis-share-unplaceable-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mark = s.notice_mark();
    let err = s.run("share.webMap", &json!({"path": dir.join("map.html").display().to_string()})).unwrap_err();
    assert!(err.contains("Unplaceable"), "{err}");
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("feature limit")), "{:?}", s.notices_since(mark));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn file_reach_never_widens_forbidden_and_hold_restricts_it() {
    use crate::render::rustgis_tiles::{address::Reach, cache};

    let mut s = Session::new(Project::default());
    let prev = s.receiving(Some(Reach::Forbidden));
    assert_eq!(s.file_reach(&json!({"path": "/tmp/a.rgis"})), Reach::Forbidden);
    assert_eq!(s.file_reach(&json!({"text": "{}"})), Reach::Forbidden);
    s.receiving(prev);

    let url = "http://10.254.253.252/forbidden-hold-regression.tif";
    let named = crate::received::hold([url], Reach::Forbidden);
    named.say(&mut s, "test file");
    assert_eq!(cache::ceiling_for(url), Reach::Public);
}

#[test]
fn download_work_returns_only_to_its_own_project_on_rollback() {
    let mut s = world();
    let pending = s.download_started();
    let ready = s.download_started();
    assert!(s.download_landed(ready, vec![1]));
    let mut other = None;
    let result = s.guarded("Task", true, |s| {
        s.run("project.new", &json!({"name":"Other"}))?;
        assert!(!s.download_under_way(pending));
        assert!(s.download_continues(ready).is_err());
        other = Some(s.download_started());
        Err("a later step failed".into())
    });
    assert!(result.is_err());
    let other = other.unwrap();
    assert!(!s.download_landed(other, vec![2]));
    assert!(s.download_landed(pending, vec![3]));
    s.download_continues(ready).unwrap();
    assert_ne!(s.download_started(), other);
    s.run("project.new", &json!({})).unwrap();
    assert!(s.download_continues(ready).is_err());
    assert!(s.download_continues(pending).is_err());
}

#[test]
fn arcgis_import_requires_the_user_for_referenced_files() {
    let s = Session::new(Project::default());
    let call = Call::command("project.importArcgisPro", json!({"path": temp_path("places.lyrx")}));
    for scope in [assistant_scope(29009), agent_scope(AgentAccess::Allow, "import-agent")] {
        let Outcome::Refused(why) = s.review(&scope, &call) else { panic!("generated file reads need the user") };
        let same = Call::command("project.importQgis", json!({"path":temp_path("places.qgs")}));
        let Outcome::Refused(qgis) = s.review(&scope, &same) else { panic!("QGIS must require user dispatch") };
        if qgis.contains("import it yourself") {
            assert!(why.contains("ArcGIS Pro") && why.contains("import it yourself"), "{why}");
        } else {
            assert_eq!(why, qgis.replace("project.importQgis", "project.importArcgisPro"));
        }
    }
}
