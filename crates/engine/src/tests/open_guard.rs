//! A file an agent's operation was let through for, at Full or Project folder access, because it
//! wasn't in RustGIS's own folders, then swapped for a link into one of them before it is opened,
//! is refused as it is opened, and nothing is added (#4005). One test per caller and level whose
//! run is now checked again; the user's own reads and an approved protected file are unchanged.
use super::*;
use crate::CmdResult;
use crate::cmd::reads::{read_ahead, read_land};
use crate::policy::{AgentAccess, AssistantAccess, Call, Effects, Outcome, Revocation, Scope};
use rustgis_analysis::control::Control;
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Live;
impl Revocation for Live {
    fn allows(&self, _: Effects) -> bool {
        true
    }
}

pub(crate) const GEOJSON: &str =
    r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"n":1},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
/// What a standalone server's refusal tells its caller to do instead.
const STANDALONE: &str = "run it in the RustGIS app or with rustgis-cli run";
/// What the assistant's and a connected agent's refusal tells them to do instead.
pub(crate) const YOURSELF: &str = "run it yourself in RustGIS";

fn standalone(access: AgentAccess) -> Scope {
    Scope::agent(access, false, "stdio", None, Arc::new(Live))
}
pub(crate) fn assistant(level: AssistantAccess) -> Scope {
    Scope::assistant(4005, Arc::new(Live)).with_access(level)
}

/// A folder holding `name`, and RustGIS's plugin folder holding a file of the same name.
pub(crate) struct Swap {
    root: PathBuf,
    folder: PathBuf,
    protected: PathBuf,
    pub(crate) file: PathBuf,
}

impl Swap {
    /// `name`, written as `bytes`, in `folder` (made under `root`) and in the plugin folder, which
    /// this sets: after [`world`], which sets its own.
    fn new(root: &Path, folder: &Path, name: &str, bytes: &[u8]) -> Self {
        let protected = root.join("plugins");
        rustgis_plugins::store::set_dir(Some(protected.clone()));
        for dir in [&protected, folder] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join(name), bytes).unwrap();
        }
        Self { root: root.to_path_buf(), folder: folder.to_path_buf(), protected, file: folder.join(name) }
    }

    /// In a fresh folder of its own for test `test`.
    pub(crate) fn fresh(test: &str, name: &str, bytes: &[u8]) -> Self {
        let root = std::env::temp_dir().join(format!("rustgis-open-guard-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        Self::new(&root, &root.join("data"), name, bytes)
    }

    /// Swaps the folder for a link into the plugin folder, as another process may: a symbolic
    /// link on Unix, a junction (which any user can make) on Windows.
    pub(crate) fn swap(&self) {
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

    /// The refusal the run gives as it opens the file, with the caller's way out.
    pub(crate) fn refusal(&self, yourself: &str) -> String {
        format!(
            "{} is in, or links into, RustGIS's own settings, data or plugin folders; use a file outside them, or {yourself}",
            self.file.display()
        )
    }

    pub(crate) fn add(&self) -> Call {
        Call::command("layer.addData", json!({"path": self.file, "qgisStyle": false}))
    }
}

impl Drop for Swap {
    /// Removes the link before the folders, so nothing is removed through it.
    fn drop(&mut self) {
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.folder);
        #[cfg(windows)]
        let _ = std::fs::remove_dir(&self.folder);
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Adds the file at `scope` as a read the app makes on a thread of its own: admitted, then its
/// folder swapped, then read and landed. The landing's result, and how many layers it added.
fn add_swapped(s: &mut Session, scope: Option<Scope>, swap: &Swap) -> (CmdResult, usize) {
    let before = s.map().layers.len();
    let p = json!({"path": swap.file, "qgisStyle": false});
    let ahead = match scope {
        Some(scope) => s.with_scope(scope, |s| read_ahead(s, "layer.addData", &p)).unwrap(),
        None => read_ahead(s, "layer.addData", &p),
    }
    .unwrap();
    swap.swap();
    let landed = ahead.run(&Control::new()).and_then(|read| read_land(s, read));
    (landed, s.map().layers.len() - before)
}

/// Adds `call`'s file at `scope` once the user has approved it, with its folder swapped between
/// the approval and the run. The run's result, and how many layers it added.
fn approve_then_swap(s: &mut Session, scope: Scope, swap: &Swap, call: &Call) -> (CmdResult, usize) {
    let before = s.map().layers.len();
    let Outcome::NeedsApproval(approved) = s.review(&scope, call) else { panic!("{} doesn't ask", swap.file.display()) };
    swap.swap();
    (s.run_permitted(scope, approved.allow(), call), s.map().layers.len() - before)
}

/// A session saved in a project folder, and a swap whose folder is `folder` (`/`-separated) under
/// the same root.
fn in_project(test: &str, folder: &str) -> (Session, Swap) {
    let root = std::env::temp_dir().join(format!("rustgis-open-guard-{}-{test}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut s = world();
    let folder = folder.split('/').fold(root.clone(), |path, part| path.join(part));
    let swap = Swap::new(&root, &folder, "roads.geojson", GEOJSON.as_bytes());
    std::fs::create_dir_all(root.join("project")).unwrap();
    s.run("project.saveAs", &json!({"path": root.join("project").join("atlas.rgis")})).unwrap();
    (s, swap)
}

/// The landing refused the file in exactly these words, and added nothing.
fn refused(swap: &Swap, (landed, added): (CmdResult, usize), yourself: &str) {
    let error = landed.unwrap_err();
    assert!(error.contains(&swap.refusal(yourself)), "{error}");
    assert_eq!(added, 0);
}

/// A standalone server at `--access full`.
#[test]
fn open_guard_refuses_a_swapped_file_for_a_standalone_server_at_full_access() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_swapped_file_for_a_standalone_server_at_full_access") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("mcp-full", "roads.geojson", GEOJSON.as_bytes());
    refused(&swap, add_swapped(&mut s, Some(standalone(AgentAccess::Level(AssistantAccess::Full))), &swap), STANDALONE);
}

/// A standalone server at `--access project-folder`, for a file in the saved project's folder.
#[test]
fn open_guard_refuses_a_swapped_file_for_a_standalone_server_at_project_folder_access() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_swapped_file_for_a_standalone_server_at_project_folder_access") {
        return;
    }
    let (mut s, swap) = in_project("mcp-folder", "project/data");
    let scope = standalone(AgentAccess::Level(AssistantAccess::ProjectFolder));
    refused(&swap, add_swapped(&mut s, Some(scope), &swap), STANDALONE);
}

/// The assistant at Project folder access, for a file in the saved project's folder.
#[test]
fn open_guard_refuses_a_swapped_file_for_the_assistant_at_project_folder_access() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_swapped_file_for_the_assistant_at_project_folder_access") {
        return;
    }
    let (mut s, swap) = in_project("assistant-folder", "project/data");
    refused(&swap, add_swapped(&mut s, Some(assistant(AssistantAccess::ProjectFolder)), &swap), YOURSELF);
}

/// An agent connected through the relay at Project folder access, for a file in the folder.
#[test]
fn open_guard_refuses_a_swapped_file_for_a_connected_agent_at_project_folder_access() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_swapped_file_for_a_connected_agent_at_project_folder_access") {
        return;
    }
    let (mut s, swap) = in_project("relay-folder", "project/data");
    let scope = Scope::agent(AgentAccess::Level(AssistantAccess::ProjectFolder), true, "relay", Some("relay".into()), Arc::new(Live));
    refused(&swap, add_swapped(&mut s, Some(scope), &swap), YOURSELF);
}

/// A standalone server started with `--yes`.
#[test]
fn open_guard_refuses_a_swapped_file_for_a_standalone_server_with_yes() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_swapped_file_for_a_standalone_server_with_yes") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("mcp-yes", "roads.geojson", GEOJSON.as_bytes());
    refused(&swap, add_swapped(&mut s, Some(standalone(AgentAccess::CliYes)), &swap), STANDALONE);
}

/// The built-in assistant at Full access.
#[test]
fn open_guard_refuses_a_swapped_file_for_the_assistant_at_full_access() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_swapped_file_for_the_assistant_at_full_access") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("assistant-full", "roads.geojson", GEOJSON.as_bytes());
    refused(&swap, add_swapped(&mut s, Some(assistant(AssistantAccess::Full)), &swap), YOURSELF);
}

/// An agent connected through the relay at Full access.
#[test]
fn open_guard_refuses_a_swapped_file_for_a_connected_agent_at_full_access() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_swapped_file_for_a_connected_agent_at_full_access") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("relay-full", "roads.geojson", GEOJSON.as_bytes());
    let scope = Scope::agent(AgentAccess::Level(AssistantAccess::Full), true, "relay", Some("relay".into()), Arc::new(Live));
    refused(&swap, add_swapped(&mut s, Some(scope), &swap), YOURSELF);
}

/// The assistant at Project folder access, for a file outside the folder the user approved: the
/// folder swapped between the approval and the run is refused as the file is opened.
#[test]
fn open_guard_refuses_a_file_swapped_after_the_users_approval() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_file_swapped_after_the_users_approval") {
        return;
    }
    let (mut s, swap) = in_project("approved", "outside");
    refused(&swap, approve_then_swap(&mut s, assistant(AssistantAccess::ProjectFolder), &swap, &swap.add()), YOURSELF);
}

/// The assistant at Full access, for Add Data with its QGIS style left on, which asks (a style's
/// pictures can't all be listed): approved, then the data file's folder swapped. The guard binds
/// the files it reads without the style; a GeoJSON file's style isn't one of them, and a native
/// raster's is ([`crate::cmd::reads`]'s `a_read_beside_runs_under_the_open_guard_of_its_run`).
#[test]
fn open_guard_refuses_a_file_swapped_after_the_users_approval_with_its_style_left_on() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_file_swapped_after_the_users_approval_with_its_style_left_on") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("approved-style", "roads.geojson", GEOJSON.as_bytes());
    let call = Call::command("layer.addData", json!({"path": swap.file}));
    refused(&swap, approve_then_swap(&mut s, assistant(AssistantAccess::Full), &swap, &call), YOURSELF);
}

/// Each format Add Data reads by path the same way: delimited text, GeoParquet and FlatGeobuf.
#[test]
fn open_guard_refuses_each_swapped_format_for_the_assistant_at_full_access() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_each_swapped_format_for_the_assistant_at_full_access") {
        return;
    }
    let mut s = world();
    let cities = s.map().layer_by_name("Cities").unwrap().dataset.clone();
    let encoded = |ext: &str| rustgis_data::io::write_bytes(&cities, ext).unwrap().0;
    for (name, bytes) in
        [("towns.csv", b"name,lon,lat\na,1,2\n".to_vec()), ("towns.parquet", encoded("parquet")), ("towns.fgb", encoded("fgb"))]
    {
        let swap = Swap::fresh(name, name, &bytes);
        refused(&swap, add_swapped(&mut s, Some(assistant(AssistantAccess::Full)), &swap), YOURSELF);
    }
}

/// A guarded run still adds a file nothing swapped.
#[test]
fn open_guard_adds_a_file_left_in_place_at_full_access() {
    if isolate_process_test("tests::open_guard::open_guard_adds_a_file_left_in_place_at_full_access") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("in-place", "roads.geojson", GEOJSON.as_bytes());
    let (before, scope) = (s.map().layers.len(), assistant(AssistantAccess::Full));
    let ahead = s.with_scope(scope, |s| read_ahead(s, "layer.addData", &json!({"path": swap.file, "qgisStyle": false}))).unwrap().unwrap();
    ahead.run(&Control::new()).and_then(|read| read_land(&mut s, read)).unwrap();
    assert_eq!(s.map().layers.len() - before, 1);
}

/// Unchanged: the user's own read follows the link, as it always has.
#[test]
fn open_guard_leaves_the_users_own_read_through_a_link() {
    if isolate_process_test("tests::open_guard::open_guard_leaves_the_users_own_read_through_a_link") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("user", "roads.geojson", GEOJSON.as_bytes());
    let (landed, added) = add_swapped(&mut s, None, &swap);
    landed.unwrap();
    assert_eq!(added, 1);
}

/// Unchanged: a file in RustGIS's own folders that the user approved for the assistant at Full
/// access is read; only a file let through without approval is checked again.
#[test]
fn open_guard_leaves_an_approved_protected_file() {
    if isolate_process_test("tests::open_guard::open_guard_leaves_an_approved_protected_file") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("approved-protected", "roads.geojson", GEOJSON.as_bytes());
    swap.swap();
    let (scope, before) = (assistant(AssistantAccess::Full), s.map().layers.len());
    let Outcome::NeedsApproval(approved) = s.review(&scope, &swap.add()) else { panic!("a protected file asks at Full access") };
    s.run_permitted(scope, approved.allow(), &swap.add()).unwrap();
    assert_eq!(s.map().layers.len() - before, 1);
}
