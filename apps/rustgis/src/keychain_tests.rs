//! Opt in with `cargo test -p rustgis --bin rustgis desktop_keychain -- --ignored`.
//! Each launch gets the desktop's preferences and UI, but never a real account or transport.

use super::{Project, RustGisApp, Session, prefs};
use egui_kittest::{Harness, kittest::Queryable};
use rustgis_assistant::{HttpResponse, chatgpt};
use rustgis_data::{
    dirs,
    secrets::{Secret, SecretError, SecretStore},
};
use rustgis_keychain::Keychain;
use serde_json::{Value, json};
use std::{
    env, fs,
    path::Path,
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

const PHASE: &str = "RUSTGIS_TEST_KEYCHAIN_PHASE";
const AI: &str = "assistant/custom";
const CHAT: &str = "chatgpt/synthetic/subject";
const DATABASES: [&str; 4] = ["connection/c1", "connection/c2", "connection/c3", "connection/c4"];
const BUCKETS: [&str; 4] = ["connection/c5", "connection/c6", "connection/c7", "connection/c8"];
const REMEMBER: &str = "Remember the key on this computer";
const SENTINEL: &str = "synthetic891";
const API_KEY: &str = "synthetic891-api";
const EDITED: &str = "synthetic891-edited";
const PASSWORD: &str = "synthetic891-password";
const ACCESS: &str = "synthetic891id";
const SECRET: &str = "synthetic891-secret";
const ENDPOINT: &str = "http://127.0.0.1:1";

fn accounts() -> impl Iterator<Item = &'static str> {
    [AI, CHAT].into_iter().chain(DATABASES).chain(BUCKETS)
}

// A fresh settings directory alone doesn't isolate the fixed provider names or connection ids.
// Only the fixture accounts can reach the system store, each under a per-run name.
struct Scoped {
    run: String,
    store: Keychain,
}

impl Scoped {
    fn new(root: &Path) -> Self {
        let run = root.file_name().unwrap().to_str().unwrap().to_owned();
        let suffix = run.strip_prefix("rustgis-keychain-").unwrap();
        assert!(suffix.len() == 20 && suffix.bytes().all(|b| b.is_ascii_alphanumeric()));
        Self { run, store: Keychain::default() }
    }

    fn name(&self, account: &str) -> String {
        assert!(accounts().any(|a| a == account), "unexpected keychain account");
        let (owner, name) = account.split_once('/').unwrap();
        format!("{owner}/{}-{name}", self.run)
    }

    fn item(&self, account: &str) -> Value {
        serde_json::from_str(self.load(account).unwrap().unwrap().expose()).unwrap()
    }
}

impl SecretStore for Scoped {
    fn load(&self, account: &str) -> Result<Option<Secret>, SecretError> {
        // Startup can ask about other accounts (e.g. Earthdata). Never look them up.
        if !accounts().any(|a| a == account) {
            return Ok(None);
        }
        self.store.load(&self.name(account))
    }
    fn save(&self, account: &str, value: &Secret) -> Result<(), SecretError> {
        self.store.save(&self.name(account), value)
    }
    fn delete(&self, account: &str) -> Result<(), SecretError> {
        self.store.delete(&self.name(account))
    }
}

// Only the parent cleans up, including when a child fails between saving and forgetting.
struct Cleanup(Scoped);

impl Drop for Cleanup {
    fn drop(&mut self) {
        for account in accounts() {
            if self.0.delete(account).is_err() {
                eprintln!("Could not clean up RustGIS fixture {}", self.0.name(account));
            }
        }
    }
}

#[test]
#[ignore = "uses the system keychain; may prompt for access"]
fn desktop_keychain() {
    if let Ok(phase) = env::var(PHASE) {
        let root = env::current_dir().unwrap();
        let scoped = Arc::new(Scoped::new(&root));
        assert!(dirs::set_root(root.clone()));
        assert_eq!(prefs::dir(), Some(root.join("config")));
        assert_eq!(chatgpt::auth_path(), Some(root.join("config/chatgpt-auth.json")));
        launch(&phase, scoped);
        return;
    }
    let dir = tempfile::Builder::new().prefix("rustgis-keychain-").rand_bytes(20).tempdir().unwrap();
    let scoped = Scoped::new(dir.path());
    for account in accounts() {
        assert!(scoped.load(account).unwrap().is_none(), "refusing to overwrite an existing item");
    }
    let cleanup = Cleanup(scoped);
    for phase in ["save", "restart"] {
        let mut command = Command::new(env::current_exe().unwrap());
        command.args(["--ignored", "--exact", "keychain_tests::desktop_keychain"]).current_dir(dir.path()).env_clear().env(PHASE, phase);
        // Preserve the OS session, not API keys, RustGIS settings overrides or agent discovery paths.
        // On macOS keep the parent's selected home/keychain. RustGIS settings still use set_root.
        #[cfg(target_os = "macos")]
        if let Some(home) = env::var_os("HOME") {
            command.env("HOME", home);
        }
        for key in ["SystemRoot", "TEMP", "TMP", "TMPDIR", "DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR", "DISPLAY", "WAYLAND_DISPLAY"] {
            if let Some(value) = env::var_os(key) {
                command.env(key, value);
            }
        }
        let output = command.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains("1 passed"), "{phase} failed: {stdout}");
        for account in accounts() {
            assert_eq!(cleanup.0.load(account).unwrap().is_some(), phase == "save", "{phase}: {account}");
        }
    }
}

fn launch(phase: &str, store: Arc<Scoped>) {
    let saving = phase == "save";
    let prefs_path = prefs::dir().unwrap().join(rustgis_engine::prefs::FILE);
    let mut services = prefs::services();
    services.secrets = Some(store.clone());
    chatgpt::set_secret_store(Some(store.clone()));
    services.http = Some(Box::new(|_, result| *result.lock().unwrap() = Some(Err("offline test".into()))));
    if saving {
        let save = services.save_pref.as_ref().unwrap();
        save("language", "en");
        save("assistant_provider", "custom");
        save("assistant_remember_key", "on");
        save("assistant_key_custom", API_KEY);
        assert!(fs::read_to_string(&prefs_path).unwrap().contains(API_KEY));
    }
    let mut app = RustGisApp::new(Session::new(Project::default())).with_services(services);
    app.run("ui.pane.assistant", Value::Null).unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1500.0, 1000.0)).build_ui_state(
        |ui, app: &mut RustGisApp| {
            app.logic(ui.ctx());
            app.ui(ui);
        },
        app,
    );
    // The Assistant moves the old key off the frame. Wait for the actual form and the result,
    // not a fixed number of frames: an OS prompt can keep the worker busy.
    let expected = if saving { API_KEY } else { EDITED };
    until(&mut h, "Assistant key did not load", |h| {
        h.state().assistant.config().is_some_and(|cfg| cfg.key == expected) && h.query_by_label(REMEMBER).is_some()
    });
    if saving {
        // The form can use the legacy value before poll_keys receives the migration reply.
        until(&mut h, "legacy key was not cleared", |_| !fs::read_to_string(&prefs_path).unwrap().contains(API_KEY));
    }
    assert_eq!(store.load(AI).unwrap(), Some(Secret::new(expected)));
    if saving {
        #[cfg(windows)]
        {
            let oversized = SENTINEL.repeat(120);
            enter_key(&mut h, &oversized);
            until(&mut h, "missing session-only warning", |h| h.query_by_label_contains("it has not been remembered").is_some());
            assert!(h.state().assistant.config().is_some_and(|cfg| cfg.key == oversized));
            assert_eq!(store.load(AI).unwrap(), Some(Secret::new(API_KEY)));
        }
        enter_key(&mut h, EDITED);
        until(&mut h, "edited key was not saved", |_| store.load(AI).unwrap() == Some(Secret::new(EDITED)));
    } else {
        h.get_by_label(REMEMBER).click();
        until(&mut h, "Remember did not forget the key", |_| store.load(AI).unwrap().is_none());
    }
    connections(h.state_mut(), &store, saving);
    sign_in(&store, saving);
    h.step();
    let prefs = fs::read_to_string(prefs_path).unwrap();
    let auth = fs::read_to_string(chatgpt::auth_path().unwrap()).unwrap();
    let project = h.state_mut().session.project.saved_text(None).unwrap().0;
    for text in [&prefs, &auth, &project] {
        assert!(!text.contains(SENTINEL), "a synthetic credential escaped the keychain");
    }
}

fn until(h: &mut Harness<'_, RustGisApp>, message: &str, ready: impl Fn(&Harness<'_, RustGisApp>) -> bool) {
    let start = Instant::now();
    while !ready(h) {
        assert!(start.elapsed() < Duration::from_secs(60), "{message}");
        h.step();
        std::thread::sleep(Duration::from_millis(10)); // test-wait: throttle frame polling while the OS may be prompting
    }
}

fn enter_key(h: &mut Harness<'_, RustGisApp>, key: &str) {
    h.get_by_label("API key").focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("API key").type_text(key);
    h.run_steps(2);
    h.get_by_label(REMEMBER).focus();
    h.run_steps(2);
}

fn connections(app: &mut RustGisApp, store: &Scoped, saving: bool) {
    // Start each destructive action with its own remembered login. In particular, don't delete
    // and immediately recreate the same Windows credential to set up the next case.
    for (account, (command, mut change)) in DATABASES.into_iter().chain(BUCKETS).zip([
        ("connection.forgetPassword", json!({})),
        ("connection.edit", json!({"address":"postgres:host=127.0.0.1 port=1 user=another dbname=gis"})),
        ("connection.edit", json!({"address":"postgres:host=127.0.0.1 port=2 user=c3 dbname=gis"})),
        ("connection.remove", json!({})),
        ("connection.forgetSavedKeys", json!({})),
        ("connection.edit", json!({"address":"http://127.0.0.1:2"})),
        ("connection.edit", json!({"options":{"credentials":"none"}})),
        ("connection.remove", json!({})),
    ]) {
        let id = account.strip_prefix("connection/").unwrap();
        if !saving {
            assert_eq!(app.run("connection.login", json!({"id":id})).unwrap()["loggedIn"], true);
            change["id"] = id.into();
            app.run(command, change).unwrap();
            assert!(store.load(account).unwrap().is_none(), "{command} left {id} in the keychain");
        } else if DATABASES.contains(&account) {
            let address = format!("postgres:host=127.0.0.1 port=1 user={id} dbname=gis");
            let result = app.run("connection.new", json!({"kind":"postgres", "name":format!("Database {id}"), "address":address})).unwrap();
            assert_eq!(result["id"], id);
            #[cfg(windows)]
            if account == DATABASES[0] {
                let oversized = json!({"id":id, "password":SENTINEL.repeat(120), "remember":true});
                let result = app.run("connection.login", oversized).unwrap();
                assert!(result["loggedIn"] == true && result["passwordSaved"] == false && result["warning"].is_string());
                assert!(!result.to_string().contains(SENTINEL));
                assert!(store.load(account).unwrap().is_none());
            }
            let login = json!({"id":id, "password":PASSWORD, "remember":true});
            assert_eq!(app.run("connection.login", login).unwrap()["passwordSaved"], true);
            let db = store.item(account);
            assert!(db["password"] == PASSWORD && db["address"] == app.session.connections.find(id).unwrap().address);
        } else {
            let params = json!({"kind":"s3", "name":format!("Bucket {id}"), "address":ENDPOINT, "options":{"credentials":"keys"}});
            assert_eq!(app.run("connection.new", params).unwrap()["id"], id);
            let login = json!({"id":id, "accessKeyId":ACCESS, "secretAccessKey":SECRET, "remember":true});
            assert_eq!(app.run("connection.login", login).unwrap()["savedKeys"], true);
            let s3 = store.item(account);
            assert!(s3["endpoint"] == ENDPOINT && s3["accessKeyId"] == ACCESS && s3["secretAccessKey"] == SECRET);
        }
    }
}

fn sign_in(store: &Scoped, saving: bool) {
    let path = chatgpt::auth_path().unwrap();
    let refresh = format!("{SENTINEL}-{}", "r".repeat(200));
    let rotated = "synthetic891-rotated";
    if saving {
        let legacy = |token: &str| {
            json!({"client_id":"synthetic", "subject":"subject", "scopes":[chatgpt::PLAN_SCOPE],
            "id_token":"synthetic891-id", "access_token":"synthetic891-access", "refresh_token":token})
            .to_string()
        };
        #[cfg(windows)]
        {
            // A real backend refusal, without locking or changing the user's keychain.
            let too_large = legacy(&refresh.repeat(8));
            fs::write(&path, &too_large).unwrap();
            assert_eq!(chatgpt::load_any().unwrap().kept, chatgpt::Kept::SettingsFile);
            assert!(fs::read_to_string(&path).unwrap() == too_large);
            assert!(store.load(CHAT).unwrap().is_none());
        }
        fs::write(&path, legacy(&refresh)).unwrap();
        assert_eq!(chatgpt::load_any().unwrap().kept, chatgpt::Kept::Keychain);
    }
    let check = |token: &str| {
        let file: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let rev = file["accounts"][0]["rev"].as_str().unwrap();
        assert!(!rev.is_empty());
        assert!(store.item(CHAT) == json!({"rev":rev, "refresh_token":token}));
        assert!(!file.to_string().contains(SENTINEL));
        rev.to_owned()
    };
    let before = check(&refresh);
    if !saving {
        // No OAuth or network: verify what would go to renewal and supply a synthetic grant.
        chatgpt::fresh(&mut |request| {
            assert!(request.url == chatgpt::TOKEN_URL && request.body.as_deref().unwrap().contains(&refresh));
            let reply = json!({"access_token":"synthetic891-next", "refresh_token":rotated, "expires_in":3600});
            Ok(HttpResponse { status: 200, body: reply.to_string().into_bytes(), headers: vec![] })
        })
        .unwrap();
        assert_ne!(before, check(rotated));
        assert!(chatgpt::sign_out().unwrap().revocation.is_some());
        assert!(store.load(CHAT).unwrap().is_none());
        chatgpt::remove("synthetic", "subject").unwrap();
        assert!(chatgpt::accounts().unwrap().is_empty());
    }
}
