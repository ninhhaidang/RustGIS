//! The MCP `snapshot`'s `save_path`, written after its deferred completion resumes: checked again
//! against RustGIS's own folders as it is written, under the admission's guard (#4005).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustgis_engine::Session;
use rustgis_engine::policy::{AgentAccess, AssistantAccess, Outcome, Scope};
use serde_json::{Value, json};

use crate::provider::ToolCall;
use crate::{mcp, tools};

/// The PNG a snapshot saves; only its bytes reach the file.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Runs test `name` alone in a fresh process, as it sets process-wide state (the plugin folder,
/// the GeoLibre tool list): `true` in the parent, which then has nothing more to do.
pub(super) fn isolated(name: &str) -> bool {
    const CHILD: &str = "RUSTGIS_ASSISTANT_OPEN_GUARD_CHILD";
    if std::env::var(CHILD).as_deref() == Ok(name) {
        return false;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", name]).env(CHILD, name).output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut summaries = stdout.lines().filter(|line| line.starts_with("test result:"));
    let ran_one = summaries.next().is_some_and(|line| line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored;"))
        && summaries.next().is_none();
    assert!(output.status.success() && ran_one, "{stdout}\n{}", String::from_utf8_lossy(&output.stderr));
    true
}

/// A folder `out` to save the snapshot in, and RustGIS's plugin folder (which this sets), both in
/// a fresh folder for test `test`. With `files`, the map also draws a PMTiles archive on this
/// computer, so the render reads files it can't all list.
struct Saving {
    folder: PathBuf,
    protected: PathBuf,
}

impl Saving {
    fn new(test: &str, s: &mut Session, files: bool) -> Self {
        let root = std::env::temp_dir().join(format!("rustgis-assistant-open-guard-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (folder, protected) = (root.join("out"), root.join("plugins"));
        for dir in [&folder, &protected] {
            std::fs::create_dir_all(dir).unwrap();
        }
        rustgis_engine::plugins::store::set_dir(Some(protected.clone()));
        if files {
            let archive = root.join("tiles.pmtiles");
            std::fs::write(&archive, b"").unwrap();
            let tiles = rustgis_engine::map::TileLayer::new("Local", rustgis_engine::map::TileKind::PmTiles, archive.display().to_string());
            s.map_mut().tiles.push(tiles);
        }
        Self { folder, protected }
    }

    /// Swaps the folder for a link into the plugin folder, as another process may: a symbolic
    /// link on Unix, a junction (which any user can make) on Windows.
    fn swap(&self) {
        std::fs::rename(&self.folder, self.folder.with_extension("was")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&self.protected, &self.folder).unwrap();
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd")
                .arg("/C")
                .arg("mklink")
                .arg("/J")
                .arg(&self.folder)
                .arg(&self.protected)
                .output()
                .unwrap();
            assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        }
    }
}

/// The words a write gives for `path`, in or linking into RustGIS's own folders.
fn protected_words(path: &Path) -> String {
    format!("{} is in, or links into, RustGIS's own settings, data or plugin folders", path.display())
}

/// Saves the snapshot `args` asks for, deferred and admitted for `scope` (approved first with
/// `approve`),
/// its folder swapped before it resumes: what the write says.
fn saved_swapped(s: &mut Session, saving: &Saving, scope: Scope, args: &Value, approve: bool) -> String {
    let call = tools::policy_call(&ToolCall { id: String::new(), name: "snapshot".into(), args: args.clone() }).unwrap().unwrap();
    let permit = approve.then(|| match s.review(&scope, &call) {
        Outcome::NeedsApproval(asked) => asked.allow(),
        _ => panic!("the snapshot should ask for approval at this access level"),
    });
    let owned = s.defer(scope.clone(), &call, permit).unwrap();
    saving.swap();
    s.finish_deferred(owned, |s| mcp::snapshot_result_checked(s, PNG, "render", true, args, None, Default::default(), &scope))
        .unwrap()
        .unwrap_err()
}

/// A render that reads no files, its `save_path` the only file: a standalone server at Full
/// access saves it without asking. Its folder swapped after admission for a link into the plugin
/// folder, the write is refused and nothing is written there.
#[test]
fn open_guard_refuses_a_snapshot_saved_by_a_standalone_server_at_full_access_swapped_after_admission() {
    if isolated("tests::open_guard::open_guard_refuses_a_snapshot_saved_by_a_standalone_server_at_full_access_swapped_after_admission") {
        return;
    }
    let mut s = super::sample();
    let saving = Saving::new("standalone-full", &mut s, false);
    let out = saving.folder.join("map.png");
    let args = json!({"mode": "render", "save_path": out.display().to_string()});
    let scope = Scope::agent(AgentAccess::Level(AssistantAccess::Full), false, "stdio", None, Arc::new(tools::Live::default()));
    let said = saved_swapped(&mut s, &saving, scope, &args, false);
    assert!(said.contains(&protected_words(&out)), "{said}");
    assert!(!saving.protected.join("map.png").exists());
}

/// A render that reads files it can't all list (a PMTiles archive on this computer): a connected
/// agent at Full access asks, and the user approves. Its folder swapped after the approval, the
/// write is refused and nothing is written there.
#[test]
fn open_guard_refuses_a_snapshot_that_reads_files_saved_by_a_connected_agent_swapped_after_the_users_approval() {
    if isolated(
        "tests::open_guard::open_guard_refuses_a_snapshot_that_reads_files_saved_by_a_connected_agent_swapped_after_the_users_approval",
    ) {
        return;
    }
    let mut s = super::sample();
    let saving = Saving::new("relay-full", &mut s, true);
    let out = saving.folder.join("map.png");
    let args = json!({"mode": "render", "save_path": out.display().to_string()});
    let scope =
        Scope::agent(AgentAccess::Level(AssistantAccess::Full), true, "relay", Some("relay".into()), Arc::new(tools::Live::default()));
    let said = saved_swapped(&mut s, &saving, scope, &args, true);
    assert!(said.contains(&protected_words(&out)), "{said}");
    assert!(!saving.protected.join("map.png").exists());
}

/// Changed words: a render that reads files it can't all list, saved in the plugin folder by a
/// standalone server with `--yes`, which can't ask: refused, as before, now naming `save_path`
/// as a protected file where it said only that the files can't all be listed. Nothing is written.
#[test]
fn open_guard_names_a_protected_snapshot_save_path_for_a_standalone_server_with_yes() {
    if isolated("tests::open_guard::open_guard_names_a_protected_snapshot_save_path_for_a_standalone_server_with_yes") {
        return;
    }
    let mut s = super::sample();
    let saving = Saving::new("standalone-yes", &mut s, true);
    let out = saving.protected.join("map.png");
    let r = super::rpc(
        &mcp::Server::new(true),
        &mut s,
        "tools/call",
        json!({"name": "snapshot", "arguments": {"mode": "render", "save_path": out.display().to_string()}}),
    );
    let said = r["content"][0]["text"].as_str().unwrap_or_default();
    assert!(r["isError"] == true && said.contains(&protected_words(&out)), "{r}");
    assert!(!out.exists());
}
