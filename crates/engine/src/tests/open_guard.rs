//! A file an agent's operation was let through for, at Full or Project folder access, because it
//! wasn't in RustGIS's own folders, then swapped for a link into one of them before it is opened,
//! is refused as it is opened, and nothing is added (#4005). So is one the user approved, or
//! remembered, at a level where every file asks (#4128). One test per caller and level whose run
//! is now checked again; the user's own reads are unchanged, and an approved protected file is read
//! with its own parts (#5119).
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
    (s.run_permitted(scope, approved.allow(), call).map_err(String::from), s.map().layers.len() - before)
}

/// A session saved in a project folder, and a swap whose folder is `folder` (`/`-separated) under
/// the same root.
fn in_project(test: &str, folder: &str) -> (Session, Swap) {
    in_project_with(test, folder, "roads.geojson", GEOJSON.as_bytes())
}

/// [`in_project`], its file `name` written as `bytes`.
fn in_project_with(test: &str, folder: &str, name: &str, bytes: &[u8]) -> (Session, Swap) {
    saved_with(world(), test, folder, name, bytes)
}

/// [`in_project_with`] for session `s`.
fn saved_with(mut s: Session, test: &str, folder: &str, name: &str, bytes: &[u8]) -> (Session, Swap) {
    let root = std::env::temp_dir().join(format!("rustgis-open-guard-{}-{test}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let folder = folder.split('/').fold(root.clone(), |path, part| path.join(part));
    let swap = Swap::new(&root, &folder, name, bytes);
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

/// The assistant at Ask, for Add Data with its QGIS style left on: approved, then the data file's
/// folder swapped. The guard binds the files it lists, the `.qml` beside the file among them
/// ([`crate::cmd::reads`]'s `a_read_beside_runs_under_the_open_guard_of_its_run`).
#[test]
fn open_guard_refuses_a_file_swapped_after_the_users_approval_with_its_style_left_on() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_file_swapped_after_the_users_approval_with_its_style_left_on") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("approved-style", "roads.geojson", GEOJSON.as_bytes());
    let call = Call::command("layer.addData", json!({"path": swap.file}));
    refused(&swap, approve_then_swap(&mut s, assistant(AssistantAccess::Ask), &swap, &call), YOURSELF);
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

/// An Arc/Info grid's files: a 4 x 2 block of one value, in one tile.
fn grid_files() -> Vec<(&'static str, Vec<u8>)> {
    let mut hdr = vec![0u8; 308];
    hdr[..8].copy_from_slice(b"GRID1.2\0");
    hdr[16..20].copy_from_slice(&1i32.to_be_bytes());
    hdr[256..264].copy_from_slice(&0.5f64.to_be_bytes());
    hdr[264..272].copy_from_slice(&0.5f64.to_be_bytes());
    for (at, v) in [(288, 1i32), (292, 1), (296, 4), (304, 2)] {
        hdr[at..at + 4].copy_from_slice(&v.to_be_bytes());
    }
    let bounds: Vec<u8> = [10.0f64, 40.0, 12.0, 41.0].iter().flat_map(|v| v.to_be_bytes()).collect();
    let payload = [0x00u8, 1, 9, 0];
    let mut data = vec![0u8; 100];
    data.extend_from_slice(&((payload.len() / 2) as u16).to_be_bytes());
    data.extend_from_slice(&payload);
    let mut index = vec![0u8; 100];
    index[..6].copy_from_slice(&[0, 0, 0x27, 0x0A, 0xFF, 0xFF]);
    index[24..28].copy_from_slice(&(108i32 / 2).to_be_bytes());
    index.extend_from_slice(&50u32.to_be_bytes());
    index.extend_from_slice(&((payload.len() / 2) as u32).to_be_bytes());
    vec![("hdr.adf", hdr), ("dblbnd.adf", bounds), ("w001001.adf", data), ("w001001x.adf", index)]
}

/// A grid in a folder of its own, and the same files in the plugin folder: a swap whose file is `hdr.adf`.
fn grid_swap(test: &str) -> Swap {
    let files = grid_files();
    let swap = Swap::fresh(test, "hdr.adf", &files[0].1);
    for dir in [&swap.folder, &swap.protected] {
        for (name, bytes) in &files[1..] {
            std::fs::write(dir.join(name), bytes).unwrap();
        }
    }
    swap
}

/// A standalone server at full access can't ask: an Arc/Info grid, named by its folder or its
/// `hdr.adf`, is a call whose files RustGIS lists, so it is added when they are outside its folders.
#[test]
fn open_guard_admits_an_arc_info_grid_by_folder_or_header_for_a_standalone_server_at_full_access() {
    if isolate_process_test(
        "tests::open_guard::open_guard_admits_an_arc_info_grid_by_folder_or_header_for_a_standalone_server_at_full_access",
    ) {
        return;
    }
    let s = world();
    let swap = grid_swap("grid-admitted");
    let scope = standalone(AgentAccess::Level(AssistantAccess::Full));
    for p in
        [json!({"path": swap.folder}), json!({"path": swap.folder, "qgisStyle": false}), json!({"path": swap.file, "qgisStyle": false})]
    {
        let outcome = s.review(&scope, &Call::command("layer.addData", p.clone()));
        assert!(matches!(outcome, Outcome::Allowed), "{p}");
    }
    // A grid with one file linked into the plugin folder is not: it is held back.
    std::fs::remove_file(swap.folder.join("dblbnd.adf")).unwrap();
    #[cfg(unix)]
    {
        let mut s = s;
        std::os::unix::fs::symlink(swap.protected.join("dblbnd.adf"), swap.folder.join("dblbnd.adf")).unwrap();
        let call = Call::command("layer.addData", json!({"path": swap.folder}));
        let error = s.run_scoped(standalone(AgentAccess::Level(AssistantAccess::Full)), &call).unwrap_err();
        assert!(error.contains("was not run") && error.contains("is in, or links into, RustGIS's own settings"), "{error}");
    }
}

/// An Arc/Info grid admitted and then swapped for a link into the plugin folder is refused as
/// its first file is opened, by either spelling.
#[test]
fn open_guard_refuses_an_arc_info_grid_swapped_after_admission_by_either_spelling() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_an_arc_info_grid_swapped_after_admission_by_either_spelling") {
        return;
    }
    for (test, header) in [("grid-swapped-folder", false), ("grid-swapped-header", true)] {
        let mut s = world();
        let swap = grid_swap(test);
        let path = if header { swap.file.clone() } else { swap.folder.clone() };
        let p = json!({"path": path, "qgisStyle": false});
        let scope = standalone(AgentAccess::Level(AssistantAccess::Full));
        let ahead = s.with_scope(scope, |s| read_ahead(s, "layer.addData", &p)).unwrap().unwrap();
        swap.swap();
        let before = s.map().layers.len();
        let landed = ahead.run(&Control::new()).and_then(|read| read_land(&mut s, read));
        let error = landed.unwrap_err();
        assert!(error.contains(&swap.refusal(STANDALONE)), "{test}: {error}");
        assert_eq!(s.map().layers.len(), before);
    }
}

/// A grid whose folder is too large to list is asked about, and the folder is bound by either spelling, so a tile
/// linked into the plugin folder after the user approved is refused as it is opened (`hdr.adf` alone binds only the
/// files named after it).
#[cfg(unix)]
#[test]
fn open_guard_refuses_a_tile_linked_after_approval_in_a_folder_too_large_to_list_by_either_spelling() {
    if isolate_process_test(
        "tests::open_guard::open_guard_refuses_a_tile_linked_after_approval_in_a_folder_too_large_to_list_by_either_spelling",
    ) {
        return;
    }
    for (test, header) in [("grid-large-folder", false), ("grid-large-header", true)] {
        let mut s = world();
        let swap = grid_swap(test);
        std::fs::remove_file(swap.folder.join("w001001.adf")).unwrap();
        // More entries than a folder is looked through for (10,000).
        for i in 0..10_000 {
            std::fs::create_dir(swap.folder.join(format!("d{i}"))).unwrap();
        }
        let path = if header { swap.file.clone() } else { swap.folder.clone() };
        let call = Call::command("layer.addData", json!({"path": path, "qgisStyle": false}));
        let scope = assistant(AssistantAccess::Ask);
        let Outcome::NeedsApproval(approved) = s.review(&scope, &call) else { panic!("{test}: a folder too large to list asks") };
        std::os::unix::fs::symlink(swap.protected.join("w001001.adf"), swap.folder.join("w001001.adf")).unwrap();
        let before = s.map().layers.len();
        let error = s.run_permitted(scope, approved.allow(), &call).map_err(String::from).unwrap_err();
        assert!(error.contains("w001001.adf is in, or links into, RustGIS's own settings"), "{test}: {error}");
        assert_eq!(s.map().layers.len(), before);
    }
}

/// A grid whose folder can be searched but not listed is asked about, and the folder is bound by the `hdr.adf` spelling
/// too (the header binds only itself), so a tile of it that links into the plugin folder is refused as it is opened.
#[cfg(unix)]
#[test]
fn open_guard_binds_the_folder_of_a_grid_header_that_cannot_be_listed() {
    use std::os::unix::fs::PermissionsExt;
    if isolate_process_test("tests::open_guard::open_guard_binds_the_folder_of_a_grid_header_that_cannot_be_listed") {
        return;
    }
    /// Gives the folder its permissions back so that it can be removed.
    struct Restore(PathBuf);
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
        }
    }
    // The header is also tried with a style beside it left on (the default): that must not drop the folder's binding.
    for (test, header, style) in
        [("grid-unlisted-folder", false, false), ("grid-unlisted-header", true, false), ("grid-unlisted-header-style", true, true)]
    {
        let mut s = world();
        let swap = grid_swap(test);
        let _restore = Restore(swap.folder.clone());
        // The tile is a link into the plugin folder, the folder searchable (x) but not readable (r).
        std::fs::remove_file(swap.folder.join("w001001.adf")).unwrap();
        std::os::unix::fs::symlink(swap.protected.join("w001001.adf"), swap.folder.join("w001001.adf")).unwrap();
        std::fs::set_permissions(&swap.folder, std::fs::Permissions::from_mode(0o111)).unwrap();
        if std::fs::read_dir(&swap.folder).is_ok() {
            return; // Running as root: a folder is listed whatever its permissions.
        }
        let path = if header { swap.file.clone() } else { swap.folder.clone() };
        let params = if style { json!({"path": path}) } else { json!({"path": path, "qgisStyle": false}) };
        let call = Call::command("layer.addData", params);
        let scope = assistant(AssistantAccess::Ask);
        let Outcome::NeedsApproval(approved) = s.review(&scope, &call) else { panic!("{test}: a folder that can't be listed asks") };
        let before = s.map().layers.len();
        let error = s.run_permitted(scope, approved.allow(), &call).map_err(String::from).unwrap_err();
        assert!(error.contains("w001001.adf is in, or links into, RustGIS's own settings"), "{test}: {error}");
        assert_eq!(s.map().layers.len(), before);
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

/// At Ask access, at Project folder access with no project folder to use, and for a relay that
/// reviews each step, every file asks, and the user's approval runs it: a folder swapped between
/// the approval and the run is refused as the file is opened, as at Full access (#4128). One test
/// per caller and level that asks for a file.
fn refuses_after_approval(test: &str, scope: Scope) {
    let mut s = world();
    let swap = Swap::fresh(test, "roads.geojson", GEOJSON.as_bytes());
    refused(&swap, approve_then_swap(&mut s, scope, &swap, &swap.add()), YOURSELF);
}

/// The assistant at Ask access.
#[test]
fn open_guard_refuses_a_file_swapped_after_approval_at_ask_access() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_file_swapped_after_approval_at_ask_access") {
        return;
    }
    refuses_after_approval("approved-ask", assistant(AssistantAccess::Ask));
}

/// The assistant at Project folder access before the project is saved, which asks as Ask access does.
#[test]
fn open_guard_refuses_a_file_swapped_after_approval_at_project_folder_access_unsaved() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_file_swapped_after_approval_at_project_folder_access_unsaved") {
        return;
    }
    refuses_after_approval("approved-unsaved", assistant(AssistantAccess::ProjectFolder));
}

/// An agent connected through the relay at Ask access.
#[test]
fn open_guard_refuses_a_file_swapped_after_approval_for_a_connected_agent_at_ask_access() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_file_swapped_after_approval_for_a_connected_agent_at_ask_access") {
        return;
    }
    let scope = Scope::agent(AgentAccess::Level(AssistantAccess::Ask), true, "relay", Some("relay".into()), Arc::new(Live));
    refuses_after_approval("approved-relay-ask", scope);
}

/// An agent connected through the relay with each step reviewed.
#[test]
fn open_guard_refuses_a_file_swapped_after_approval_for_a_relay_that_reviews_each_step() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_file_swapped_after_approval_for_a_relay_that_reviews_each_step") {
        return;
    }
    let scope = Scope::agent(AgentAccess::Review, true, "relay", Some("relay".into()), Arc::new(Live));
    refuses_after_approval("approved-relay-review", scope);
}

/// An approval the user remembered at Ask access, as the assistant reuses it: the same call
/// reviewed again after the folder was swapped is covered by it and runs without asking, on the
/// plan the first review guarded, so the file is refused as it is opened.
#[test]
fn open_guard_refuses_a_file_swapped_before_a_remembered_approval_covers_the_call_again() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_file_swapped_before_a_remembered_approval_covers_the_call_again") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("remembered", "roads.geojson", GEOJSON.as_bytes());
    let call = swap.add();
    let Outcome::NeedsApproval(first) = s.review(&assistant(AssistantAccess::Ask), &call) else { panic!("a file asks at Ask access") };
    let remembered = first.remember().expect("a file's approval can be remembered at Ask access");
    swap.swap();
    let Outcome::NeedsApproval(mut again) = s.review(&assistant(AssistantAccess::Ask), &call) else { panic!("a file asks at Ask access") };
    assert!(again.adopt_remembered(&remembered), "the remembered approval covers the same call");
    let before = s.map().layers.len();
    let ran = s.run_permitted(assistant(AssistantAccess::Ask), again.allow(), &call).map_err(String::from);
    refused(&swap, (ran, s.map().layers.len() - before), YOURSELF);
}

/// The same, run on the remembered approval itself ([`Session::run_remembered`]).
#[test]
fn open_guard_refuses_a_file_swapped_before_a_remembered_approval_runs() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_file_swapped_before_a_remembered_approval_runs") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("remembered-run", "roads.geojson", GEOJSON.as_bytes());
    let call = swap.add();
    let Outcome::NeedsApproval(first) = s.review(&assistant(AssistantAccess::Ask), &call) else { panic!("a file asks at Ask access") };
    let remembered = first.remember().expect("a file's approval can be remembered at Ask access");
    swap.swap();
    let before = s.map().layers.len();
    let ran = s.run_remembered(assistant(AssistantAccess::Ask), &remembered, &call).map_err(String::from);
    refused(&swap, (ran, s.map().layers.len() - before), YOURSELF);
}

/// A remembered approval that doesn't cover the call (another file) isn't adopted: the call's own
/// review stands, and approving it adds that file, not the remembered one.
#[test]
fn open_guard_keeps_the_review_of_a_call_a_remembered_approval_does_not_cover() {
    if isolate_process_test("tests::open_guard::open_guard_keeps_the_review_of_a_call_a_remembered_approval_does_not_cover") {
        return;
    }
    let mut s = world();
    let first = Swap::fresh("remembered-first", "roads.geojson", GEOJSON.as_bytes());
    let other = Swap::fresh("remembered-other", "roads.geojson", GEOJSON.as_bytes());
    let scope = assistant(AssistantAccess::Ask);
    let Outcome::NeedsApproval(approved) = s.review(&scope, &first.add()) else { panic!("a file asks at Ask access") };
    let remembered = approved.remember().expect("a file's approval can be remembered at Ask access");
    let call = other.add();
    let Outcome::NeedsApproval(mut again) = s.review(&scope, &call) else { panic!("a file asks at Ask access") };
    assert!(!again.adopt_remembered(&remembered), "an approval of another file doesn't cover this call");
    let before = s.map().layers.len();
    s.run_permitted(scope, again.allow(), &call).unwrap();
    assert_eq!(s.map().layers.len() - before, 1, "the call's own file is added");
}

/// A guarded run approved at Ask access still adds a file nothing swapped.
#[test]
fn open_guard_adds_a_file_left_in_place_after_approval_at_ask_access() {
    if isolate_process_test("tests::open_guard::open_guard_adds_a_file_left_in_place_after_approval_at_ask_access") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("in-place-ask", "roads.geojson", GEOJSON.as_bytes());
    let (scope, before) = (assistant(AssistantAccess::Ask), s.map().layers.len());
    let Outcome::NeedsApproval(approved) = s.review(&scope, &swap.add()) else { panic!("a file asks at Ask access") };
    s.run_permitted(scope, approved.allow(), &swap.add()).unwrap();
    assert_eq!(s.map().layers.len() - before, 1);
}

/// Unchanged: a file in RustGIS's own folders that the user approved at Ask access is read, as at
/// Full access; only a file outside them when it was approved is checked again.
#[test]
fn open_guard_leaves_an_approved_protected_file_at_ask_access() {
    if isolate_process_test("tests::open_guard::open_guard_leaves_an_approved_protected_file_at_ask_access") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("approved-protected-ask", "roads.geojson", GEOJSON.as_bytes());
    swap.swap();
    let (scope, before) = (assistant(AssistantAccess::Ask), s.map().layers.len());
    let Outcome::NeedsApproval(approved) = s.review(&scope, &swap.add()) else { panic!("a file asks at Ask access") };
    s.run_permitted(scope, approved.allow(), &swap.add()).unwrap();
    assert_eq!(s.map().layers.len() - before, 1);
}

/// The refusal a run gives as it writes `path`, with the caller's way out.
fn refusal_at(path: &Path, yourself: &str) -> String {
    format!(
        "{} is in, or links into, RustGIS's own settings, data or plugin folders; use a file outside them, or {yourself}",
        path.display()
    )
}

/// Exports the Cities layer to `out` at `scope` as the app does on a thread of its own: admitted,
/// then its folder swapped, then written and landed. The landing's result.
fn export_swapped(s: &mut Session, scope: Option<Scope>, swap: &Swap, out: &Path) -> CmdResult {
    let p = json!({"layer": "Cities", "path": out});
    let start = |s: &mut Session| crate::cmd::exports::export_start(s, "share.exportLayer", &p);
    let run = match scope {
        Some(scope) => s.with_scope(scope, start).unwrap(),
        None => start(s),
    }
    .unwrap();
    swap.swap();
    let started = run.started();
    let done = run.run(&Control::new());
    crate::cmd::exports::export_land(s, started, done)
}

/// The export was refused in exactly these words, and wrote nothing into the plugin folder.
fn export_refused(swap: &Swap, out: &Path, landed: CmdResult, yourself: &str) {
    let error = landed.unwrap_err();
    assert!(error.contains(&refusal_at(out, yourself)), "{error}");
    assert!(!swap.protected.join(out.file_name().unwrap()).exists(), "written into the plugin folder");
}

/// [`export_swapped`] at `scope` to `out.geojson` in a fresh swap's folder, refused.
fn export_refused_at(test: &str, scope: Scope, yourself: &str) {
    let mut s = world();
    let swap = Swap::fresh(test, "roads.geojson", GEOJSON.as_bytes());
    let out = swap.folder.join("out.geojson");
    export_refused(&swap, &out, export_swapped(&mut s, Some(scope), &swap, &out), yourself);
}

/// [`export_refused_at`] for a saved project's folder.
fn export_refused_in_project(test: &str, scope: Scope, yourself: &str) {
    let (mut s, swap) = in_project(test, "project/data");
    let out = swap.folder.join("out.geojson");
    export_refused(&swap, &out, export_swapped(&mut s, Some(scope), &swap, &out), yourself);
}

/// A standalone server at `--access full`: an export's destination swapped after admission.
#[test]
fn open_guard_refuses_an_export_swapped_for_a_standalone_server_at_full_access() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_an_export_swapped_for_a_standalone_server_at_full_access") {
        return;
    }
    export_refused_at("export-mcp-full", standalone(AgentAccess::Level(AssistantAccess::Full)), STANDALONE);
}

/// A standalone server at `--access project-folder`, exporting into the saved project's folder.
#[test]
fn open_guard_refuses_an_export_swapped_for_a_standalone_server_at_project_folder_access() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_an_export_swapped_for_a_standalone_server_at_project_folder_access") {
        return;
    }
    export_refused_in_project("export-mcp-folder", standalone(AgentAccess::Level(AssistantAccess::ProjectFolder)), STANDALONE);
}

/// A standalone server started with `--yes`.
#[test]
fn open_guard_refuses_an_export_swapped_for_a_standalone_server_with_yes() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_an_export_swapped_for_a_standalone_server_with_yes") {
        return;
    }
    export_refused_at("export-mcp-yes", standalone(AgentAccess::CliYes), STANDALONE);
}

/// The built-in assistant at Full access.
#[test]
fn open_guard_refuses_an_export_swapped_for_the_assistant_at_full_access() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_an_export_swapped_for_the_assistant_at_full_access") {
        return;
    }
    export_refused_at("export-assistant-full", assistant(AssistantAccess::Full), YOURSELF);
}

/// The assistant at Project folder access, exporting into the saved project's folder.
#[test]
fn open_guard_refuses_an_export_swapped_for_the_assistant_at_project_folder_access() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_an_export_swapped_for_the_assistant_at_project_folder_access") {
        return;
    }
    export_refused_in_project("export-assistant-folder", assistant(AssistantAccess::ProjectFolder), YOURSELF);
}

/// An agent connected through the relay at Full access.
#[test]
fn open_guard_refuses_an_export_swapped_for_a_connected_agent_at_full_access() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_an_export_swapped_for_a_connected_agent_at_full_access") {
        return;
    }
    let scope = Scope::agent(AgentAccess::Level(AssistantAccess::Full), true, "relay", Some("relay".into()), Arc::new(Live));
    export_refused_at("export-relay-full", scope, YOURSELF);
}

/// An agent connected through the relay at Project folder access, into the project's folder.
#[test]
fn open_guard_refuses_an_export_swapped_for_a_connected_agent_at_project_folder_access() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_an_export_swapped_for_a_connected_agent_at_project_folder_access") {
        return;
    }
    let scope = Scope::agent(AgentAccess::Level(AssistantAccess::ProjectFolder), true, "relay", Some("relay".into()), Arc::new(Live));
    export_refused_in_project("export-relay-folder", scope, YOURSELF);
}

/// The assistant at Project folder access, exporting outside the folder, which the user approved:
/// the folder swapped between the approval and the run is refused as the file is written, where
/// the approved run writes it (`run_permitted`), under the run's guard.
#[test]
fn open_guard_refuses_an_export_swapped_after_the_users_approval() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_an_export_swapped_after_the_users_approval") {
        return;
    }
    let (mut s, swap) = in_project("export-approved", "outside");
    let out = swap.folder.join("out.geojson");
    let call = Call::command("share.exportLayer", json!({"layer": "Cities", "path": out}));
    let (landed, _) = approve_then_swap(&mut s, assistant(AssistantAccess::ProjectFolder), &swap, &call);
    export_refused(&swap, &out, landed, YOURSELF);
}

/// Save As, which names its file (`file_given`), at Project folder access outside the folder: the
/// approved save into a folder swapped after the approval is refused as it is written.
#[test]
fn open_guard_refuses_a_project_saved_as_into_a_folder_swapped_after_the_users_approval() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_project_saved_as_into_a_folder_swapped_after_the_users_approval") {
        return;
    }
    let (mut s, swap) = in_project("saveas-approved", "outside");
    let out = swap.folder.join("copy.rgis");
    let call = Call::command("project.saveAs", json!({"path": out}));
    let (landed, _) = approve_then_swap(&mut s, assistant(AssistantAccess::ProjectFolder), &swap, &call);
    export_refused(&swap, &out, landed, YOURSELF);
}

/// A guarded export still writes a destination nothing swapped.
#[test]
fn open_guard_writes_an_export_left_in_place_at_full_access() {
    if isolate_process_test("tests::open_guard::open_guard_writes_an_export_left_in_place_at_full_access") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("export-in-place", "roads.geojson", GEOJSON.as_bytes());
    let out = swap.folder.join("out.geojson");
    let p = json!({"layer": "Cities", "path": out});
    let run =
        s.with_scope(assistant(AssistantAccess::Full), |s| crate::cmd::exports::export_start(s, "share.exportLayer", &p)).unwrap().unwrap();
    let started = run.started();
    let done = run.run(&Control::new());
    crate::cmd::exports::export_land(&mut s, started, done).unwrap();
    assert!(out.is_file());
}

/// Unchanged: the user's own export follows the link, as it always has.
#[test]
fn open_guard_leaves_the_users_own_export_through_a_link() {
    if isolate_process_test("tests::open_guard::open_guard_leaves_the_users_own_export_through_a_link") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("export-user", "roads.geojson", GEOJSON.as_bytes());
    let out = swap.folder.join("out.geojson");
    export_swapped(&mut s, None, &swap, &out).unwrap();
    assert!(swap.protected.join("out.geojson").is_file());
}

/// Makes the file pass for the plugin folder's copy, as one swapped for it would be: the same size
/// and modification time, which is all a file's version compares on Windows.
fn alike(swap: &Swap) {
    let kept = std::fs::metadata(swap.protected.join(swap.file.file_name().unwrap())).unwrap();
    std::fs::File::options().write(true).open(&swap.file).unwrap().set_modified(kept.modified().unwrap()).unwrap();
}

/// Add Data reading the file in place, made to pass for the copy ([`alike`]).
fn in_place(swap: &Swap) -> Call {
    alike(swap);
    Call::command("layer.addData", json!({"path": swap.file, "stream": true, "qgisStyle": false}))
}

/// The file added in place (`added`, the command's result), its folder then swapped, and the
/// layer read again as the map reads it after the run: the error that read leaves on the layer.
fn read_again_swapped(s: &mut Session, added: CmdResult, swap: &Swap) -> Option<String> {
    let id = added.unwrap()["layer"].as_u64().unwrap() as u32;
    assert!(s.map().layer(id).unwrap().is_streamed(), "{} is read in place", swap.file.display());
    swap.swap();
    s.map_mut().sync_sources(&rustgis_geom::Extent::new(-180.0, -90.0, 180.0, 90.0), 1000.0, true);
    s.map().layer(id).unwrap().source.as_ref().unwrap().read_error()
}

/// The later read refused the file in exactly these words.
fn refused_later(swap: &Swap, error: Option<String>, yourself: &str) {
    let error = error.expect("the swapped file was read");
    assert!(error.contains(&swap.refusal(yourself)), "{error}");
}

/// A file read in place at `scope`, swapped after the run: its later read is refused.
fn in_place_refused(test: &str, folder: Option<&str>, scope: Scope, yourself: &str) {
    let (mut s, swap) = match folder {
        Some(folder) => in_project(test, folder),
        None => (world(), Swap::fresh(test, "roads.geojson", GEOJSON.as_bytes())),
    };
    let added = s.run_scoped(scope, &in_place(&swap)).map_err(String::from);
    refused_later(&swap, read_again_swapped(&mut s, added, &swap), yourself);
}

/// Read in place for a standalone server at `--access full`.
#[test]
fn open_guard_refuses_a_file_read_in_place_and_swapped_for_a_standalone_server_at_full_access() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_file_read_in_place_and_swapped_for_a_standalone_server_at_full_access")
    {
        return;
    }
    in_place_refused("later-mcp-full", None, standalone(AgentAccess::Level(AssistantAccess::Full)), STANDALONE);
}

/// Read in place for a standalone server at `--access project-folder`, in the project's folder.
#[test]
fn open_guard_refuses_a_file_read_in_place_and_swapped_for_a_standalone_server_at_project_folder_access() {
    if isolate_process_test(
        "tests::open_guard::open_guard_refuses_a_file_read_in_place_and_swapped_for_a_standalone_server_at_project_folder_access",
    ) {
        return;
    }
    in_place_refused("later-mcp-folder", Some("project/data"), standalone(AgentAccess::Level(AssistantAccess::ProjectFolder)), STANDALONE);
}

/// Read in place for a standalone server started with `--yes`.
#[test]
fn open_guard_refuses_a_file_read_in_place_and_swapped_for_a_standalone_server_with_yes() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_file_read_in_place_and_swapped_for_a_standalone_server_with_yes") {
        return;
    }
    in_place_refused("later-mcp-yes", None, standalone(AgentAccess::CliYes), STANDALONE);
}

/// Read in place for the assistant at Full access.
#[test]
fn open_guard_refuses_a_file_read_in_place_and_swapped_for_the_assistant_at_full_access() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_file_read_in_place_and_swapped_for_the_assistant_at_full_access") {
        return;
    }
    in_place_refused("later-assistant-full", None, assistant(AssistantAccess::Full), YOURSELF);
}

/// Read in place for the assistant at Project folder access, in the project's folder.
#[test]
fn open_guard_refuses_a_file_read_in_place_and_swapped_for_the_assistant_at_project_folder_access() {
    if isolate_process_test(
        "tests::open_guard::open_guard_refuses_a_file_read_in_place_and_swapped_for_the_assistant_at_project_folder_access",
    ) {
        return;
    }
    in_place_refused("later-assistant-folder", Some("project/data"), assistant(AssistantAccess::ProjectFolder), YOURSELF);
}

/// Read in place for an agent connected through the relay at Full access.
#[test]
fn open_guard_refuses_a_file_read_in_place_and_swapped_for_a_connected_agent_at_full_access() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_file_read_in_place_and_swapped_for_a_connected_agent_at_full_access") {
        return;
    }
    let scope = Scope::agent(AgentAccess::Level(AssistantAccess::Full), true, "relay", Some("relay".into()), Arc::new(Live));
    in_place_refused("later-relay-full", None, scope, YOURSELF);
}

/// Read in place for an agent connected through the relay at Project folder access.
#[test]
fn open_guard_refuses_a_file_read_in_place_and_swapped_for_a_connected_agent_at_project_folder_access() {
    if isolate_process_test(
        "tests::open_guard::open_guard_refuses_a_file_read_in_place_and_swapped_for_a_connected_agent_at_project_folder_access",
    ) {
        return;
    }
    let scope = Scope::agent(AgentAccess::Level(AssistantAccess::ProjectFolder), true, "relay", Some("relay".into()), Arc::new(Live));
    in_place_refused("later-relay-folder", Some("project/data"), scope, YOURSELF);
}

/// Read in place once the user approved it for the assistant at Project folder access (a file
/// outside the folder), swapped after the run.
#[test]
fn open_guard_refuses_a_file_read_in_place_and_swapped_after_the_users_approval() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_file_read_in_place_and_swapped_after_the_users_approval") {
        return;
    }
    let (mut s, swap) = in_project("later-approved", "outside");
    let scope = assistant(AssistantAccess::ProjectFolder);
    let Outcome::NeedsApproval(approved) = s.review(&scope, &in_place(&swap)) else { panic!("a file outside the folder asks") };
    let added = s.run_permitted(scope, approved.allow(), &in_place(&swap)).map_err(String::from);
    refused_later(&swap, read_again_swapped(&mut s, added, &swap), YOURSELF);
}

/// Read in place for the assistant at Full access as the desktop adds it, on a read made on a
/// thread of its own (`reads::ahead`), which opens the source: swapped after it lands.
#[test]
fn open_guard_refuses_a_file_read_in_place_ahead_and_swapped_for_the_assistant_at_full_access() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_file_read_in_place_ahead_and_swapped_for_the_assistant_at_full_access")
    {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("later-ahead", "roads.geojson", GEOJSON.as_bytes());
    alike(&swap);
    let p = json!({"path": swap.file, "stream": true, "qgisStyle": false});
    let ahead = s.with_scope(assistant(AssistantAccess::Full), |s| read_ahead(s, "layer.addData", &p)).unwrap().unwrap();
    let added = ahead.run(&Control::new()).and_then(|read| read_land(&mut s, read));
    refused_later(&swap, read_again_swapped(&mut s, added, &swap), YOURSELF);
}

/// Unchanged: the user's own file read in place isn't refused through a link; only its version
/// is compared, as it always has been.
#[test]
fn open_guard_leaves_the_users_own_file_read_in_place_through_a_link() {
    if isolate_process_test("tests::open_guard::open_guard_leaves_the_users_own_file_read_in_place_through_a_link") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("later-user", "roads.geojson", GEOJSON.as_bytes());
    alike(&swap);
    let added = s.run("layer.addData", &json!({"path": swap.file, "stream": true, "qgisStyle": false}));
    let error = read_again_swapped(&mut s, added, &swap);
    assert!(!error.as_deref().is_some_and(|e| e.contains("RustGIS's own settings")), "{error:?}");
}

/// A large tiled GeoTIFF (`super::tiled_files::checkerboard`), as `checks.tif` in a fresh swap's
/// folder and in the plugin folder: read in place when added past the size held whole.
fn tiled(test: &str) -> Swap {
    tiled_alike(Swap::fresh(test, "checks.tif", &tiled_bytes(test)))
}

/// The bytes of a large tiled GeoTIFF (`super::tiled_files::checkerboard`).
fn tiled_bytes(test: &str) -> Vec<u8> {
    let made = std::env::temp_dir().join(format!("rustgis-open-guard-{}-{test}-made", std::process::id()));
    std::fs::create_dir_all(&made).unwrap();
    let bytes = std::fs::read(super::tiled_files::checkerboard(&made)).unwrap();
    let _ = std::fs::remove_dir_all(&made);
    bytes
}

/// The tiled file made to pass for the plugin folder's copy ([`alike`]).
fn tiled_alike(swap: Swap) -> Swap {
    alike(&swap);
    // A raster's version on Windows is its creation time too, which a file made to pass for
    // another can set as well.
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTimesExt;
        let kept = std::fs::metadata(swap.protected.join("checks.tif")).unwrap();
        let times = std::fs::FileTimes::new().set_modified(kept.modified().unwrap()).set_created(kept.created().unwrap());
        std::fs::File::options().write(true).open(&swap.file).unwrap().set_times(times).unwrap();
    }
    swap
}

/// The start of the error a read of a file read in place gives when the file's version (its size
/// and times, on Unix its inode too) isn't the one it was read at.
const CHANGED: &str = "the file changed while it was read";

/// The map zoomed in on 80 of the tiled file's pixels a side, drawn 320 pixels a side: read from
/// its full-size tiles.
fn drawn_zoomed_in(s: &mut Session) -> Result<Vec<u8>, String> {
    let side = 80.0 / 1024.0;
    s.run("map.zoomToExtent", &json!({"extent": [10.4, 45.4, 10.4 + side, 45.4 + side]})).unwrap();
    crate::cmd::share::map_png(s, Some(320.0), Some(320.0), None)
}

/// The tiled file added for the assistant at Full access, read in place, then its folder swapped.
fn tiled_added_then_swapped(s: &mut Session, swap: &Swap) {
    let added = s.run_scoped(assistant(AssistantAccess::Full), &swap.add()).unwrap();
    let id = added["layer"].as_u64().unwrap() as u32;
    assert!(s.map().layer(id).and_then(|l| l.raster.as_ref()).is_some_and(|rl| rl.tiled), "read in place");
    swap.swap();
}

/// Added for the assistant at Full access, a large tiled GeoTIFF is read in place: its header and
/// sidecar on the tile workers, its overview on threads of its own. Swapped after its admission,
/// it is refused there, and nothing is added.
#[test]
fn open_guard_refuses_a_tiled_raster_swapped_after_admission_for_the_assistant_at_full_access() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_tiled_raster_swapped_after_admission_for_the_assistant_at_full_access")
    {
        return;
    }
    let mut s = world();
    let swap = tiled("tiled-add");
    let _held = super::tiled_files::HeldWhole::at(1_000_000);
    refused(&swap, add_swapped(&mut s, Some(assistant(AssistantAccess::Full)), &swap), YOURSELF);
}

/// Added for the assistant at Full access and read in place, then swapped: the map drawn zoomed
/// in, as the user sees it, reads the file's tiles under the guard the layer kept.
#[test]
fn open_guard_refuses_a_tiled_raster_drawn_after_it_was_swapped_for_the_assistant_at_full_access() {
    if isolate_process_test(
        "tests::open_guard::open_guard_refuses_a_tiled_raster_drawn_after_it_was_swapped_for_the_assistant_at_full_access",
    ) {
        return;
    }
    let mut s = world();
    let swap = tiled("tiled-draw");
    let _held = super::tiled_files::HeldWhole::at(1_000_000);
    tiled_added_then_swapped(&mut s, &swap);
    // A tile's error isn't kept with its words, only that it failed: the same swap of the user's
    // own file draws (`open_guard_leaves_the_users_own_tiled_raster_drawn_through_a_link`). On
    // Unix the swap changes the file's inode, which its version check refuses first.
    let drawn = drawn_zoomed_in(&mut s).unwrap_err();
    let refused = drawn == "checks: some of its tiles couldn't be read, so the image isn't written";
    assert!(refused || cfg!(unix) && drawn.contains(CHANGED), "{drawn}");
}

/// Added for the assistant at Full access and read in place, then swapped: the user's Reload Data
/// reads the file again under the guard the layer kept.
#[test]
fn open_guard_refuses_a_tiled_raster_reloaded_after_it_was_swapped_for_the_assistant_at_full_access() {
    if isolate_process_test(
        "tests::open_guard::open_guard_refuses_a_tiled_raster_reloaded_after_it_was_swapped_for_the_assistant_at_full_access",
    ) {
        return;
    }
    let mut s = world();
    let swap = tiled("tiled-reload");
    let _held = super::tiled_files::HeldWhole::at(1_000_000);
    tiled_added_then_swapped(&mut s, &swap);
    let error = s.run("layer.reloadData", &json!({"layer": "checks"})).unwrap_err();
    assert!(error.contains(&swap.refusal(YOURSELF)) || cfg!(unix) && error.contains("changed"), "{error}");
}

/// Unchanged: the user's own tiled file, read in place and drawn through a link, isn't refused.
#[test]
fn open_guard_leaves_the_users_own_tiled_raster_drawn_through_a_link() {
    if isolate_process_test("tests::open_guard::open_guard_leaves_the_users_own_tiled_raster_drawn_through_a_link") {
        return;
    }
    let mut s = world();
    let swap = tiled("tiled-user");
    let _held = super::tiled_files::HeldWhole::at(1_000_000);
    s.run("layer.addData", &json!({"path": swap.file, "qgisStyle": false})).unwrap();
    swap.swap();
    let drawn = drawn_zoomed_in(&mut s);
    assert!(drawn.is_ok() || cfg!(unix) && drawn.as_ref().err().is_some_and(|e| e.contains(CHANGED)), "{drawn:?}");
}

/// The tiled file added at `scope`, read in place, swapped after its admission: refused there, and
/// nothing is added.
fn tiled_refused(test: &str, scope: Scope, yourself: &str) {
    let mut s = world();
    let swap = tiled(test);
    let _held = super::tiled_files::HeldWhole::at(1_000_000);
    refused(&swap, add_swapped(&mut s, Some(scope), &swap), yourself);
}

/// A tiled file for a standalone server at `--access full`.
#[test]
fn open_guard_refuses_a_tiled_raster_swapped_after_admission_for_a_standalone_server_at_full_access() {
    if isolate_process_test(
        "tests::open_guard::open_guard_refuses_a_tiled_raster_swapped_after_admission_for_a_standalone_server_at_full_access",
    ) {
        return;
    }
    tiled_refused("tiled-mcp-full", standalone(AgentAccess::Level(AssistantAccess::Full)), STANDALONE);
}

/// A tiled file for a standalone server started with `--yes`.
#[test]
fn open_guard_refuses_a_tiled_raster_swapped_after_admission_for_a_standalone_server_with_yes() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_tiled_raster_swapped_after_admission_for_a_standalone_server_with_yes")
    {
        return;
    }
    tiled_refused("tiled-mcp-yes", standalone(AgentAccess::CliYes), STANDALONE);
}

/// A tiled file for an agent connected through the relay at Full access.
#[test]
fn open_guard_refuses_a_tiled_raster_swapped_after_admission_for_a_connected_agent_at_full_access() {
    if isolate_process_test(
        "tests::open_guard::open_guard_refuses_a_tiled_raster_swapped_after_admission_for_a_connected_agent_at_full_access",
    ) {
        return;
    }
    let scope = Scope::agent(AgentAccess::Level(AssistantAccess::Full), true, "relay", Some("relay".into()), Arc::new(Live));
    tiled_refused("tiled-relay-full", scope, YOURSELF);
}

/// A tiled file beside the project's folder, which `scope` at Project folder access asks for:
/// approved, then swapped before the run reads it.
fn tiled_approved(test: &str, scope: Scope) {
    let (mut s, swap) = in_project_with(test, "beside/data", "checks.tif", &tiled_bytes(test));
    let swap = tiled_alike(swap);
    let _held = super::tiled_files::HeldWhole::at(1_000_000);
    let call = swap.add();
    refused(&swap, approve_then_swap(&mut s, scope, &swap, &call), YOURSELF);
}

/// The assistant at Project folder access.
#[test]
fn open_guard_refuses_a_tiled_raster_swapped_after_the_users_approval_for_the_assistant_at_project_folder_access() {
    if isolate_process_test(
        "tests::open_guard::open_guard_refuses_a_tiled_raster_swapped_after_the_users_approval_for_the_assistant_at_project_folder_access",
    ) {
        return;
    }
    tiled_approved("tiled-approved-assistant", assistant(AssistantAccess::ProjectFolder));
}

/// An agent connected through the relay at Project folder access.
#[test]
fn open_guard_refuses_a_tiled_raster_swapped_after_the_users_approval_for_a_connected_agent_at_project_folder_access() {
    if isolate_process_test(
        "tests::open_guard::open_guard_refuses_a_tiled_raster_swapped_after_the_users_approval_for_a_connected_agent_at_project_folder_access",
    ) {
        return;
    }
    let scope = Scope::agent(AgentAccess::Level(AssistantAccess::ProjectFolder), true, "relay", Some("relay".into()), Arc::new(Live));
    tiled_approved("tiled-approved-relay", scope);
}

/// A later command that names a tiled layer the assistant added at Full access, not its file,
/// after the layer's folder was swapped: its read of the file runs under the guard the layer kept,
/// not the run's, which binds no file. `test` names the test's folders.
fn later(test: &str) -> (Session, Swap, super::tiled_files::HeldWhole) {
    let mut s = world();
    let swap = tiled(test);
    let held = super::tiled_files::HeldWhole::at(1_000_000);
    s.run("layer.addDataText", &json!({"fileName": "zone.geojson", "text": ZONE, "name": "zone"})).unwrap();
    tiled_added_then_swapped(&mut s, &swap);
    (s, swap, held)
}

/// A polygon over part of the tiled file.
const ZONE: &str = r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {"id": 1},
    "geometry": {"type": "Polygon", "coordinates": [[[10.40, 45.40], [10.42, 45.40], [10.42, 45.42], [10.40, 45.42], [10.40, 45.40]]]}}]}"#;

/// Whether `said` is the refusal of `swap`'s file: in the admission's words, or on Unix, where the
/// swap changes the file's inode, the version check's.
fn refused_now(swap: &Swap, said: &str) -> bool {
    said.contains(&swap.refusal(YOURSELF)) || cfg!(unix) && said.contains("changed")
}

/// The assistant's later run of `command` on the layer, its error. The commands that read pixels
/// of a layer read in place, other than a tool's run and Process, ask first when an agent runs
/// them, as RustGIS can't list the files they read: `by_user` runs those as the user, or an agent
/// the user approved, does, under the guard the layer kept all the same.
fn later_error(s: &mut Session, command: &str, p: Value, by_user: bool) -> String {
    let ran = if by_user {
        s.run(command, &p)
    } else {
        s.run_scoped(assistant(AssistantAccess::Full), &Call::command(command, p)).map_err(String::from)
    };
    match ran {
        Ok(v) => format!("ran: {v}"),
        Err(e) => e,
    }
}

/// Identify.
#[test]
fn open_guard_refuses_a_tiled_raster_identified_after_it_was_swapped() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_tiled_raster_identified_after_it_was_swapped") {
        return;
    }
    let (mut s, swap, _held) = later("later-identify");
    let found = s.run("identify", &json!({"lon": 10.41, "lat": 45.41})).unwrap();
    let checks = found["results"].as_array().into_iter().flatten().find(|r| r["layer"] == "checks").cloned().unwrap_or(found.clone());
    assert_eq!(checks["pixelState"], "failed", "{found}");
    assert!(refused_now(&swap, checks["pixelError"].as_str().unwrap_or("")), "{found}");
}

/// A spectral profile at a point.
#[test]
fn open_guard_refuses_a_tiled_raster_profiled_after_it_was_swapped() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_tiled_raster_profiled_after_it_was_swapped") {
        return;
    }
    let (mut s, swap, _held) = later("later-spectral");
    let error = later_error(&mut s, "raster.spectral", json!({"layer": "checks", "lon": 10.41, "lat": 45.41}), true);
    assert!(refused_now(&swap, &error), "{error}");
}

/// A spectral profile over a zone.
#[test]
fn open_guard_refuses_a_tiled_raster_zone_profiled_after_it_was_swapped() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_tiled_raster_zone_profiled_after_it_was_swapped") {
        return;
    }
    let (mut s, swap, _held) = later("later-zone");
    let error = later_error(&mut s, "raster.spectral", json!({"layer": "checks", "zone": "zone"}), true);
    assert!(refused_now(&swap, &error), "{error}");
}

/// Heights from the layer as an elevation surface, for a point added.
#[test]
fn open_guard_refuses_a_tiled_raster_used_as_a_surface_after_it_was_swapped() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_tiled_raster_used_as_a_surface_after_it_was_swapped") {
        return;
    }
    let (mut s, swap, _held) = later("later-surface");
    s.run("layer.template", &json!({"template": "points", "name": "Target"})).unwrap();
    s.run("edit.elevation", &json!({"mode": "surface", "surface": "checks"})).unwrap();
    let error = later_error(&mut s, "edit.addPoint", json!({"layer": "Target", "x": 10.41, "y": 45.41}), true);
    assert!(refused_now(&swap, &error), "{error}");
}

/// A tool that reads the whole file.
#[test]
fn open_guard_refuses_a_tiled_raster_read_by_a_tool_after_it_was_swapped() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_tiled_raster_read_by_a_tool_after_it_was_swapped") {
        return;
    }
    let (mut s, swap, _held) = later("later-tool");
    let p = json!({"tool": "zonalStats", "params": {"raster": "checks", "polygons": "zone", "output": "stats"}});
    let error = later_error(&mut s, "gp.run", p, false);
    assert!(refused_now(&swap, &error) && s.map().layer_by_name("stats").is_none(), "{error}");
}

/// A command that reads only its part of the file.
#[test]
fn open_guard_refuses_a_tiled_raster_clipped_after_it_was_swapped() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_tiled_raster_clipped_after_it_was_swapped") {
        return;
    }
    let (mut s, swap, _held) = later("later-clip");
    let p = json!({"layer": "checks", "operation": "clip", "extent": [10.4, 45.4, 10.42, 45.42], "name": "clip"});
    let error = later_error(&mut s, "raster.process", p, false);
    assert!(refused_now(&swap, &error) && s.map().layer_by_name("clip").is_none(), "{error}");
}

/// A command that reads the whole file in its run (`workflows::Input::read`).
#[test]
fn open_guard_refuses_a_tiled_raster_read_whole_by_a_command_after_it_was_swapped() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_tiled_raster_read_whole_by_a_command_after_it_was_swapped") {
        return;
    }
    let (mut s, swap, _held) = later("later-whole");
    let p = json!({"layer": "checks", "index": "ndvi", "red": 1, "nir": 2, "name": "index"});
    let error = later_error(&mut s, "raster.index", p, true);
    assert!(refused_now(&swap, &error) && s.map().layer_by_name("index").is_none(), "{error}");
}

/// A command that reads the file a block at a time.
#[test]
fn open_guard_refuses_a_tiled_raster_read_in_blocks_after_it_was_swapped() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_tiled_raster_read_in_blocks_after_it_was_swapped") {
        return;
    }
    let (mut s, swap, _held) = later("later-blocks");
    crate::cmd::in_blocks::BLOCKS_PAST.with(|c| c.set(Some(1_000_000)));
    let p = json!({"layer": "checks", "index": "ndvi", "red": 1, "nir": 2, "name": "index"});
    let error = later_error(&mut s, "raster.index", p, true);
    crate::cmd::in_blocks::BLOCKS_PAST.with(|c| c.set(None));
    assert!(refused_now(&swap, &error) && s.map().layer_by_name("index").is_none(), "{error}");
}

/// Original Image Grid, which reads the file's own grid (`image_grid::read`).
#[test]
fn open_guard_refuses_a_tiled_raster_image_grid_read_after_it_was_swapped() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_tiled_raster_image_grid_read_after_it_was_swapped") {
        return;
    }
    let (s, swap, _held) = later("later-grid");
    let error = crate::image_grid::read(s.map().layer_by_name("checks").unwrap().raster.as_ref().unwrap()).err().unwrap_or_default();
    assert!(refused_now(&swap, &error), "{error}");
}

/// Raster to PMTiles, which draws the file as the map does.
#[test]
fn open_guard_refuses_a_tiled_raster_exported_to_pmtiles_after_it_was_swapped() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_tiled_raster_exported_to_pmtiles_after_it_was_swapped") {
        return;
    }
    let (mut s, swap, _held) = later("later-pmtiles");
    // A file the run does make (as on `main`) lands in the test's own folder, in its own process.
    std::env::set_current_dir(&swap.root).unwrap();
    let error = later_error(
        &mut s,
        "gp.run",
        json!({"tool": "rasterToPmtiles", "params": {"input": "checks", "minZoom": 10, "maxZoom": 10}}),
        true,
    );
    assert!(s.take_gp_files().is_empty(), "{error}");
    // A refused tile keeps no words: the archive isn't written for a tile that couldn't be read.
    assert!(error.contains("couldn't be read") || refused_now(&swap, &error), "{error}");
}

/// A package, which embeds a raster's file: the file is left linked by its path.
#[test]
fn open_guard_leaves_a_tiled_raster_swapped_after_admission_out_of_a_package() {
    if isolate_process_test("tests::open_guard::open_guard_leaves_a_tiled_raster_swapped_after_admission_out_of_a_package") {
        return;
    }
    let (s, _swap, _held) = later("later-package");
    let layer = s.map().layer_by_name("checks").unwrap().clone();
    let embedded = crate::cmd::items::embed_layer(layer, &mut crate::cmd::items::MAX_EMBED.clone());
    let rl = embedded.raster.unwrap();
    assert!(rl.embedded.is_none() && rl.path.is_some(), "left linked by its path");
}

/// A suite tool (`geolibre`) with a raster input, an input of several files it takes as text, and
/// a text option: what its staging (`gp::tiled_inputs`) makes of `p`.
#[cfg(feature = "geolibre")]
fn suite_staged(s: &Session, p: Value) -> Result<usize, String> {
    crate::cmd::gp::external_load_manifests(
        &json!([{"id": "staging", "display_name": "Staging", "params": [
            {"name": "raster", "io_role": "input", "data_kind": "raster"},
            {"name": "files", "io_role": "input", "data_kind": "file", "schema": {"cardinality": "many"}},
            {"name": "expression", "data_kind": "string"},
            {"name": "output", "io_role": "output", "data_kind": "raster"}
        ]}])
        .to_string(),
    )
    .unwrap();
    let spec = rustgis_analysis::tool("geolibre:staging").unwrap();
    let tiled = crate::cmd::gp::Tiled::ByPath;
    crate::cmd::gp::tiled_inputs(s.map(), Some(spec), &p, tiled, &mut Vec::new(), &mut Vec::new(), &mut Vec::new()).map(|r| r.len())
}

/// A suite tool, which opens the file in a process of its own: checked before it's staged, in each
/// way the suite reads a layer's name (`rustgis_analysis::layer_list`): one of several separated by
/// `;`, padded, or in an array, for a raster input or one of several files it takes as text.
#[cfg(feature = "geolibre")]
#[test]
fn open_guard_refuses_a_tiled_raster_staged_for_a_suite_tool_after_it_was_swapped() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_tiled_raster_staged_for_a_suite_tool_after_it_was_swapped") {
        return;
    }
    let (s, swap, _held) = later("later-suite");
    let staged: Vec<_> = [
        json!({"raster": "checks"}),
        json!({"raster": "zone; checks"}),
        json!({"raster": [" checks "]}),
        json!({"files": "zone;checks"}),
        json!({"files": [" checks "]}),
    ]
    .into_iter()
    .map(|p| (suite_staged(&s, p.clone()), p))
    .filter(|(staged, _)| !staged.as_ref().is_err_and(|e| e.contains(&swap.refusal(YOURSELF))))
    .collect();
    assert!(staged.is_empty(), "{staged:?}");
}

/// A suite tool whose tools were loaded again since it was found is refused: the names its staging
/// checks are those of the load it came from, which the suite's metadata no longer is.
#[cfg(feature = "geolibre")]
#[test]
fn open_guard_refuses_a_suite_tool_from_an_earlier_load() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_suite_tool_from_an_earlier_load") {
        return;
    }
    let (s, _swap, _held) = later("later-suite-reload");
    suite_staged(&s, json!({"expression": "checks"})).unwrap();
    let earlier = rustgis_analysis::tool("geolibre:staging").unwrap();
    suite_staged(&s, json!({"expression": "checks"})).unwrap();
    let tiled = crate::cmd::gp::Tiled::ByPath;
    let staged = crate::cmd::gp::tiled_inputs(s.map(), Some(earlier), &json!({}), tiled, &mut Vec::new(), &mut Vec::new(), &mut Vec::new());
    assert!(staged.as_ref().is_err_and(|e| e.contains("different loads")), "{:?}", staged.map(|r| r.len()));
}

/// A suite tool's text option, and its output's name, name no layer it stages: one equal to the
/// swapped layer's name is no refusal.
#[cfg(feature = "geolibre")]
#[test]
fn open_guard_leaves_a_suite_tools_text_option_named_after_a_swapped_raster() {
    if isolate_process_test("tests::open_guard::open_guard_leaves_a_suite_tools_text_option_named_after_a_swapped_raster") {
        return;
    }
    let (s, _swap, _held) = later("later-suite-option");
    let refused: Vec<_> = [json!({"expression": "checks"}), json!({"expression": "zone;checks"}), json!({"output": "checks"})]
        .into_iter()
        .map(|p| (suite_staged(&s, p.clone()), p))
        .filter(|(staged, _)| staged.is_err())
        .collect();
    assert!(refused.is_empty(), "{refused:?}");
}

/// The same file, added by `run` (the assistant at Full access, or the user) at the size held
/// whole, then its folder swapped. Held whole, it is read again only by its path: when packaged,
/// and when a suite tool stages it.
fn whole_added_then_swapped(test: &str, run: impl FnOnce(&mut Session, &Swap) -> Value) -> (Session, Swap) {
    let mut s = world();
    let swap = tiled(test);
    let added = run(&mut s, &swap);
    let id = added["layer"].as_u64().unwrap() as u32;
    assert!(s.map().layer(id).and_then(|l| l.raster.as_ref()).is_some_and(|rl| !rl.tiled && rl.path.is_some()), "held whole");
    swap.swap();
    (s, swap)
}

/// What a package and a suite tool's staging make of the layer `checks`: whether its file was
/// embedded, and the staging's error.
fn packaged_and_staged(s: &Session) -> (bool, Option<String>) {
    let layer = s.map().layer_by_name("checks").unwrap().clone();
    let embedded = crate::cmd::items::embed_layer(layer, &mut crate::cmd::items::MAX_EMBED.clone()).raster.unwrap().embedded.is_some();
    #[cfg(feature = "geolibre")]
    let staged = suite_staged(s, json!({"raster": "checks"})).err();
    // Without the suite, nothing is staged.
    #[cfg(not(feature = "geolibre"))]
    let staged = None;
    (embedded, staged)
}

/// A raster the assistant added held whole, its file swapped after: a package leaves it linked by
/// its path, and a suite tool's staging refuses it, as a tiled one.
#[test]
fn open_guard_refuses_a_raster_held_whole_packaged_or_staged_after_it_was_swapped() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_raster_held_whole_packaged_or_staged_after_it_was_swapped") {
        return;
    }
    let (s, swap) = whole_added_then_swapped("whole-agent", |s, swap| s.run_scoped(assistant(AssistantAccess::Full), &swap.add()).unwrap());
    let (embedded, staged) = packaged_and_staged(&s);
    assert!(!embedded, "left linked by its path");
    assert!(cfg!(not(feature = "geolibre")) || staged.as_deref().is_some_and(|e| e.contains(&swap.refusal(YOURSELF))), "{staged:?}");
}

/// Unchanged: the user's own raster held whole, swapped the same way, is packaged and staged.
#[test]
fn open_guard_leaves_the_users_own_raster_held_whole_packaged_and_staged_through_a_link() {
    if isolate_process_test("tests::open_guard::open_guard_leaves_the_users_own_raster_held_whole_packaged_and_staged_through_a_link") {
        return;
    }
    let (s, _swap) =
        whole_added_then_swapped("whole-user", |s, swap| s.run("layer.addData", &json!({"path": swap.file, "qgisStyle": false})).unwrap());
    let (embedded, staged) = packaged_and_staged(&s);
    assert!(embedded && staged.is_none(), "{staged:?}");
}

/// Unchanged: the user's own tiled file, swapped the same way, is read by each of these.
#[test]
fn open_guard_leaves_the_users_own_tiled_raster_read_by_later_commands_through_a_link() {
    if isolate_process_test("tests::open_guard::open_guard_leaves_the_users_own_tiled_raster_read_by_later_commands_through_a_link") {
        return;
    }
    let mut s = world();
    let swap = tiled("later-user");
    let _held = super::tiled_files::HeldWhole::at(1_000_000);
    s.run("layer.addDataText", &json!({"fileName": "zone.geojson", "text": ZONE, "name": "zone"})).unwrap();
    s.run("layer.addData", &json!({"path": swap.file, "qgisStyle": false})).unwrap();
    swap.swap();
    // On Unix the swap changes the file's inode, which the version check refuses, as on `main`;
    // any other error fails the test there too.
    let ran = |s: &mut Session, command: &str, p: Value| -> Result<Value, String> {
        match s.run(command, &p) {
            Err(e) if cfg!(unix) && e.contains("changed") => Ok(json!(e)),
            r => r,
        }
    };
    ran(&mut s, "raster.spectral", json!({"layer": "checks", "lon": 10.41, "lat": 45.41})).unwrap();
    ran(&mut s, "raster.spectral", json!({"layer": "checks", "zone": "zone"})).unwrap();
    ran(&mut s, "gp.run", json!({"tool": "zonalStats", "params": {"raster": "checks", "polygons": "zone", "output": "stats"}})).unwrap();
    ran(&mut s, "raster.process", json!({"layer": "checks", "operation": "clip", "extent": [10.4, 45.4, 10.42, 45.42], "name": "clip"}))
        .unwrap();
    #[cfg(feature = "geolibre")]
    suite_staged(&s, json!({"raster": "checks"})).unwrap();
    let layer = s.map().layer_by_name("checks").unwrap().clone();
    let embedded = crate::cmd::items::embed_layer(layer, &mut crate::cmd::items::MAX_EMBED.clone());
    assert!(embedded.raster.unwrap().embedded.is_some(), "embedded");
}

/// The session `made` makes saved in a project folder; command `id` writing `name` in a folder outside it, approved
/// at Project folder access (it asks there, and at Full access, as it can't list every file it
/// reads), then the folder swapped before it runs: refused as the file is written (#4005), and
/// nothing written into the plugin folder.
fn approved_write_refused(made: impl FnOnce() -> Session, test: &str, id: &str, name: &str, params: impl FnOnce(&Path) -> Value) {
    if let Some((swap, out, landed)) = approved_write(made, test, assistant(AssistantAccess::ProjectFolder), id, name, params) {
        export_refused(&swap, &out, landed, YOURSELF);
    }
}

/// [`approved_write_refused`]'s run for `scope`: its swap, file and landing (`None` in the
/// process that only starts the test's own).
fn approved_write(
    made: impl FnOnce() -> Session,
    test: &str,
    scope: Scope,
    id: &str,
    name: &str,
    params: impl FnOnce(&Path) -> Value,
) -> Option<(Swap, PathBuf, CmdResult)> {
    if isolate_process_test(&format!("tests::open_guard::open_guard_refuses_{test}_swapped_after_the_users_approval")) {
        return None;
    }
    let (mut s, swap) = saved_with(made(), test, "outside", "roads.geojson", GEOJSON.as_bytes());
    let out = swap.folder.join(name);
    let call = Call::command(id, params(&out));
    let (landed, _) = approve_then_swap(&mut s, scope, &swap, &call);
    Some((swap, out, landed))
}

/// A session with the sample project and a tiny raster.
fn with_scene() -> Session {
    isolate_plugins();
    super::with_raster()
}

#[test]
fn open_guard_refuses_a_raster_export_swapped_after_the_users_approval() {
    approved_write_refused(with_scene, "a_raster_export", "share.exportRaster", "out.tif", |out| json!({"layer": "scene", "path": out}));
}

#[test]
fn open_guard_refuses_a_map_export_with_a_raster_swapped_after_the_users_approval() {
    approved_write_refused(
        with_scene,
        "a_map_export_with_a_raster",
        "share.exportMap",
        "map.png",
        |out| json!({"path": out, "width": 64, "height": 48}),
    );
}

#[test]
fn open_guard_refuses_a_shapefile_export_swapped_after_the_users_approval() {
    approved_write_refused(world, "a_shapefile_export", "share.exportLayer", "cities.shp", |out| json!({"layer": "Cities", "path": out}));
}

#[test]
fn open_guard_refuses_a_shapefile_table_export_swapped_after_the_users_approval() {
    let made = || {
        let mut s = world();
        s.run("layer.addDataText", &json!({"fileName": "counts.csv", "text": "k,v\na,1\n"})).unwrap();
        s
    };
    approved_write_refused(
        made,
        "a_shapefile_table_export",
        "share.exportTable",
        "counts.shp",
        |out| json!({"table": "counts", "path": out}),
    );
}

#[test]
fn open_guard_refuses_a_layout_export_swapped_after_the_users_approval() {
    let made = || {
        let mut s = world();
        s.run("layout.new", &json!({"page": "a5", "template": "map"})).unwrap();
        s
    };
    approved_write_refused(made, "a_layout_export", "layout.export", "page.png", |out| json!({"layout": 0, "path": out, "dpi": 36}));
}

/// The layout is still made: a coverage image it can't write is a warning.
#[test]
fn open_guard_refuses_a_publication_coverage_swapped_after_the_users_approval() {
    let ran = approved_write(
        with_scene,
        "a_publication_coverage",
        assistant(AssistantAccess::ProjectFolder),
        "layout.publication",
        "coverage.png",
        |out| json!({"coverage": out}),
    );
    if let Some((swap, out, landed)) = ran {
        let warnings = landed.unwrap()["warnings"].to_string();
        assert!(warnings.contains(&refusal_at(&out, YOURSELF).replace('\\', "\\\\")), "{warnings}");
        assert!(!swap.protected.join("coverage.png").exists(), "written into the plugin folder");
    }
}

#[test]
fn open_guard_refuses_a_report_export_swapped_after_the_users_approval() {
    let made = || {
        let mut s = world();
        s.run("report.new", &json!({"layer": "Countries", "name": "Relief", "fields": ["name"], "where": "name LIKE 'F%'"})).unwrap();
        s
    };
    approved_write_refused(
        made,
        "a_report_export",
        "report.export",
        "report.pdf",
        |out| json!({"report": "Relief", "path": out, "dpi": 36}),
    );
}

#[test]
fn open_guard_refuses_a_presentation_export_swapped_after_the_users_approval() {
    let made = || {
        let mut s = world();
        s.run("presentation.new", &json!({"name": "Deck"})).unwrap();
        s.run("presentation.mapPage", &json!({"title": "Map", "at": 0})).unwrap();
        s
    };
    approved_write_refused(made, "a_presentation_export", "presentation.export", "deck.pdf", |out| json!({"path": out, "dpi": 36}));
}

#[test]
fn open_guard_refuses_a_project_template_swapped_after_the_users_approval() {
    approved_write_refused(world, "a_project_template", "project.saveTemplate", "atlas.rgistemplate", |out| json!({"path": out}));
}

#[test]
fn open_guard_refuses_a_project_package_swapped_after_the_users_approval() {
    approved_write_refused(world, "a_project_package", "project.package", "atlas.rgispkg", |out| json!({"path": out}));
}

#[test]
fn open_guard_refuses_a_saved_map_swapped_after_the_users_approval() {
    approved_write_refused(world, "a_saved_map", "map.save", "world.rgismap", |out| json!({"path": out}));
}

#[test]
fn open_guard_refuses_a_map_package_swapped_after_the_users_approval() {
    approved_write_refused(world, "a_map_package", "map.package", "world.rgismpk", |out| json!({"path": out}));
}

#[test]
fn open_guard_refuses_a_results_package_swapped_after_the_users_approval() {
    let made = || {
        let mut s = world();
        s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Cities", "distance": 100}})).unwrap();
        s
    };
    approved_write_refused(made, "a_results_package", "gp.package", "results.rgisgpk", |out| json!({"path": out}));
}

#[test]
fn open_guard_refuses_a_saved_layer_swapped_after_the_users_approval() {
    approved_write_refused(world, "a_saved_layer", "layer.save", "cities.rgislyr", |out| json!({"layer": "Cities", "path": out}));
}

#[test]
fn open_guard_refuses_a_field_package_swapped_after_the_users_approval() {
    approved_write_refused(world, "a_field_package", "offline.package", "site.rgisfield", |out| json!({"path": out, "name": "Site"}));
}

#[test]
fn open_guard_refuses_a_conversion_swapped_after_the_users_approval() {
    approved_write_refused(
        world,
        "a_conversion",
        "data.convert",
        "cities.geojson",
        |out| json!({"layer": "Cities", "format": "geojson", "path": out}),
    );
}

#[test]
fn open_guard_refuses_an_orbit_swapped_after_the_users_approval() {
    approved_write_refused(
        world,
        "an_orbit",
        "map.exportOrbit",
        "orbit.zip",
        |out| json!({"path": out, "frames": 2, "width": 64, "height": 64}),
    );
}

#[test]
fn open_guard_refuses_a_block_model_swapped_after_the_users_approval() {
    approved_write_refused(
        || super::block_model::blocked().0,
        "a_block_model",
        "map.exportBlock",
        "block.glb",
        |out| json!({"path": out, "texture": 256}),
    );
}

#[test]
fn open_guard_refuses_a_time_export_swapped_after_the_users_approval() {
    let made = || {
        let mut s = world();
        let events = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"when":"2020-01-01"},"geometry":{"type":"Point","coordinates":[0,0]}},{"type":"Feature","properties":{"when":"2021-01-01"},"geometry":{"type":"Point","coordinates":[1,1]}}]}"#;
        s.run("layer.addDataText", &json!({"fileName": "events.geojson", "text": events})).unwrap();
        s.run("time.bind", &json!({"layer": "events", "field": "when"})).unwrap();
        s
    };
    approved_write_refused(made, "a_time_export", "time.export", "steps.zip", |out| json!({"path": out, "width": 64, "height": 64}));
}

#[test]
fn open_guard_refuses_a_3d_export_swapped_after_the_users_approval() {
    approved_write_refused(
        world,
        "a_3d_export",
        "share.export3d",
        "countries.obj",
        |out| json!({"layer": "Countries", "path": out, "heightField": "pop_est", "zScale": 0.00001}),
    );
}

/// At Full access, where a tool that writes a file asks.
#[test]
fn open_guard_refuses_a_tool_output_file_swapped_after_the_users_approval() {
    let ran = approved_write(
        world,
        "a_tool_output_file",
        assistant(AssistantAccess::Full),
        "gp.run",
        "cities.pmtiles",
        |out| json!({"tool": "vectorToPmtiles", "params": {"input": "Cities", "minZoom": 0, "maxZoom": 0, "output": out}}),
    );
    if let Some((swap, out, landed)) = ran {
        export_refused(&swap, &out, landed, YOURSELF);
    }
}

/// The other callers that ask for an export's approval: Export Raster to `out.tif` for `scope`,
/// approved, then swapped. `test` names the test.
fn raster_export_refused(test: &str, scope: Scope) {
    let ran = approved_write(with_scene, test, scope, "share.exportRaster", "out.tif", |out| json!({"layer": "scene", "path": out}));
    if let Some((swap, out, landed)) = ran {
        export_refused(&swap, &out, landed, YOURSELF);
    }
}

#[test]
fn open_guard_refuses_a_raster_export_for_the_assistant_at_full_access_swapped_after_the_users_approval() {
    raster_export_refused("a_raster_export_for_the_assistant_at_full_access", assistant(AssistantAccess::Full));
}

#[test]
fn open_guard_refuses_a_raster_export_for_a_connected_agent_at_full_access_swapped_after_the_users_approval() {
    let scope = Scope::agent(AgentAccess::Level(AssistantAccess::Full), true, "relay", Some("relay".into()), Arc::new(Live));
    raster_export_refused("a_raster_export_for_a_connected_agent_at_full_access", scope);
}

#[test]
fn open_guard_refuses_a_raster_export_for_a_connected_agent_at_project_folder_access_swapped_after_the_users_approval() {
    let scope = Scope::agent(AgentAccess::Level(AssistantAccess::ProjectFolder), true, "relay", Some("relay".into()), Arc::new(Live));
    raster_export_refused("a_raster_export_for_a_connected_agent_at_project_folder_access", scope);
}

/// Changed words: what a caller that can't ask is told of an export that can't list every file it
/// reads, its destination `out.tif` in the plugin folder (`test` names its folders): its refusal
/// names the destination as a protected file, where it said only that the files can't all be
/// listed. It is refused, as before, and nothing is written. (A caller that asks is shown "this
/// operation needs approval at Full access" either way.)
fn said_of_a_protected_destination(test: &str, scope: Scope) {
    let mut s = with_scene();
    let swap = Swap::fresh(test, "roads.geojson", GEOJSON.as_bytes());
    let out = swap.protected.join("out.tif");
    let call = Call::command("share.exportRaster", json!({"layer": "scene", "path": out}));
    let said = s.run_scoped(scope, &call).unwrap_err();
    assert!(said.contains(&refusal_at(&out, STANDALONE)), "{said}");
    assert!(!out.exists());
}

/// A standalone server at Full access.
#[test]
fn open_guard_names_a_protected_destination_for_a_standalone_server_at_full_access() {
    if isolate_process_test("tests::open_guard::open_guard_names_a_protected_destination_for_a_standalone_server_at_full_access") {
        return;
    }
    said_of_a_protected_destination("named-mcp-full", standalone(AgentAccess::Level(AssistantAccess::Full)));
}

/// A standalone server with `--yes`.
#[test]
fn open_guard_names_a_protected_destination_for_a_standalone_server_with_yes() {
    if isolate_process_test("tests::open_guard::open_guard_names_a_protected_destination_for_a_standalone_server_with_yes") {
        return;
    }
    said_of_a_protected_destination("named-mcp-yes", standalone(AgentAccess::CliYes));
}

/// Changed words: an export that can't list every file it reads, its destination behind a link
/// whose folder is gone, can't be checked: a standalone server at Full access is refused, as
/// before, saying it couldn't resolve the destination, where it said only that the files can't
/// all be listed. Nothing is written.
#[test]
fn open_guard_says_an_unresolved_destination_for_a_standalone_server_at_full_access() {
    if isolate_process_test("tests::open_guard::open_guard_says_an_unresolved_destination_for_a_standalone_server_at_full_access") {
        return;
    }
    let mut s = with_scene();
    let swap = Swap::fresh("unresolved-destination", "roads.geojson", GEOJSON.as_bytes());
    let (gone, link) = (swap.root.join("gone"), swap.root.join("link"));
    std::fs::create_dir_all(&gone).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&gone, &link).unwrap();
    #[cfg(windows)]
    assert!(std::process::Command::new("cmd").arg("/C").arg("mklink").arg("/J").arg(&link).arg(&gone).output().unwrap().status.success());
    std::fs::remove_dir(&gone).unwrap();
    let out = link.join("out.tif");
    let call = Call::command("share.exportRaster", json!({"layer": "scene", "path": out}));
    let said = s.run_scoped(standalone(AgentAccess::Level(AssistantAccess::Full)), &call).unwrap_err();
    assert!(said.contains(&rustgis_data::open_guard::unresolved(&out, false, STANDALONE)), "{said}");
    assert!(!gone.exists());
}

/// The project items, models, rasters and relationships the commands below save or share (as
/// the browser's file tests make them), with an animation of two keyframes.
fn with_items() -> Session {
    isolate_plugins();
    let files = super::write_notices::Files::new();
    let mut s = super::browser_exports::items(&files, false);
    s.run("animation.add", &Value::Null).unwrap();
    s.run("animation.add", &json!({"seconds": 1})).unwrap();
    s
}

/// A command that saves or shares a file at `path` (`name` in a folder outside the project's),
/// approved at Project folder access, then swapped: `params` are its others. `test` names it.
fn saved_item_refused(test: &str, id: &str, name: &str, params: Value) {
    approved_write_refused(with_items, test, id, name, |out| {
        let mut params = params;
        params["path"] = json!(out);
        params
    });
}

#[test]
fn open_guard_refuses_a_saved_layout_swapped_after_the_users_approval() {
    saved_item_refused("a_saved_layout", "layout.save", "l.rgislayout", json!({"layout": "Page"}));
}

#[test]
fn open_guard_refuses_a_saved_report_swapped_after_the_users_approval() {
    saved_item_refused("a_saved_report", "report.save", "r.rgisreport", json!({"report": "List"}));
}

#[test]
fn open_guard_refuses_a_report_template_swapped_after_the_users_approval() {
    saved_item_refused("a_report_template", "report.saveTemplate", "r.rgisrpttemplate", json!({"report": "List"}));
}

#[test]
fn open_guard_refuses_a_saved_presentation_swapped_after_the_users_approval() {
    saved_item_refused("a_saved_presentation", "presentation.save", "s.rgispres", json!({}));
}

#[test]
fn open_guard_refuses_a_saved_notebook_swapped_after_the_users_approval() {
    saved_item_refused("a_saved_notebook", "notebook.save", "n.rgisnb", json!({}));
}

#[test]
fn open_guard_refuses_saved_style_items_swapped_after_the_users_approval() {
    saved_item_refused("saved_style_items", "style.save", "s.rgisstyle", json!({}));
}

#[test]
fn open_guard_refuses_saved_color_ramps_swapped_after_the_users_approval() {
    saved_item_refused("saved_color_ramps", "ramp.save", "r.rgisramp", json!({}));
}

#[test]
fn open_guard_refuses_a_saved_task_swapped_after_the_users_approval() {
    saved_item_refused("a_saved_task", "task.save", "k.rgistask", json!({"task": "Steps"}));
}

#[test]
fn open_guard_refuses_saved_bookmarks_swapped_after_the_users_approval() {
    saved_item_refused("saved_bookmarks", "bookmark.save", "b.rgisbookmarks", json!({}));
}

#[test]
fn open_guard_refuses_a_saved_curve_swapped_after_the_users_approval() {
    saved_item_refused("a_saved_curve", "raster.saveCurve", "c.acv", json!({"layer": "scene"}));
}

#[test]
fn open_guard_refuses_a_new_project_template_swapped_after_the_users_approval() {
    saved_item_refused("a_new_project_template", "project.newTemplate", "n.rgistemplate", json!({"name": "Mine"}));
}

#[test]
fn open_guard_refuses_a_deep_learning_package_swapped_after_the_users_approval() {
    saved_item_refused("a_deep_learning_package", "dl.package", "c.rgisdlpk", json!({"model": "cover"}));
}

#[test]
fn open_guard_refuses_hosted_imagery_swapped_after_the_users_approval() {
    saved_item_refused("hosted_imagery", "imagery.hostedImagery", "tiles.zip", json!({"layer": "scene", "maxZoom": 8}));
}

#[test]
fn open_guard_refuses_an_exported_mesh_swapped_after_the_users_approval() {
    saved_item_refused("an_exported_mesh", "imagery.mesh", "dem.obj", json!({"layer": "Dem"}));
}

#[test]
fn open_guard_refuses_an_exported_model_swapped_after_the_users_approval() {
    saved_item_refused("an_exported_model", "model.export", "ring.model.json", json!({"name": "Ring"}));
}

#[test]
fn open_guard_refuses_an_exported_animation_swapped_after_the_users_approval() {
    saved_item_refused("an_exported_animation", "animation.export", "a.zip", json!({"fps": 5, "width": 64, "height": 64}));
}

#[test]
fn open_guard_refuses_a_shared_web_map_swapped_after_the_users_approval() {
    saved_item_refused("a_shared_web_map", "share.webMap", "map.html", json!({}));
}

#[test]
fn open_guard_refuses_a_shared_web_layer_swapped_after_the_users_approval() {
    saved_item_refused("a_shared_web_layer", "share.webLayer", "layer.zip", json!({"layer": "Places"}));
}

#[test]
fn open_guard_refuses_a_shared_web_style_swapped_after_the_users_approval() {
    saved_item_refused("a_shared_web_style", "share.webStyle", "style.json", json!({"layer": "Places"}));
}

#[test]
fn open_guard_refuses_a_shared_locator_swapped_after_the_users_approval() {
    saved_item_refused("a_shared_locator", "share.locator", "find.rgisloc", json!({"layer": "Places"}));
}

#[test]
fn open_guard_refuses_a_shared_geodata_service_swapped_after_the_users_approval() {
    saved_item_refused("a_shared_geodata_service", "share.geodataService", "data.zip", json!({}));
}

#[test]
fn open_guard_refuses_a_shared_web_tool_swapped_after_the_users_approval() {
    saved_item_refused("a_shared_web_tool", "share.webTool", "tool.rgistool", json!({"model": "Ring"}));
}

#[test]
fn open_guard_refuses_a_shared_web_scene_swapped_after_the_users_approval() {
    saved_item_refused("a_shared_web_scene", "share.webScene", "scene.gltf", json!({}));
}

#[test]
fn open_guard_refuses_a_shared_link_chart_swapped_after_the_users_approval() {
    saved_item_refused("a_shared_link_chart", "share.linkChart", "chart.html", json!({}));
}

#[test]
fn open_guard_refuses_an_exported_session_log_swapped_after_the_users_approval() {
    saved_item_refused("an_exported_session_log", "project.exportLog", "log.csv", json!({}));
}

#[test]
fn open_guard_refuses_a_session_log_exported_at_full_access_swapped_after_the_users_approval() {
    let test = "a_session_log_exported_at_full_access";
    let scope = assistant(AssistantAccess::Full);
    if let Some((swap, out, landed)) = approved_write(with_items, test, scope, "project.exportLog", "log.csv", |out| json!({"path": out})) {
        export_refused(&swap, &out, landed, YOURSELF);
    }
}

#[test]
fn open_guard_refuses_a_mosaic_swapped_after_the_users_approval() {
    saved_item_refused("a_mosaic", "raster.mosaic", "m.tif", json!({"inputs": ["Dem", "Dem"]}));
}

#[test]
fn open_guard_refuses_a_mosaic_at_a_padded_path_swapped_after_the_users_approval() {
    let params = |out: &Path| json!({"inputs": ["Dem", "Dem"], "path": format!(" {} ", out.display())});
    approved_write_refused(with_items, "a_mosaic_at_a_padded_path", "raster.mosaic", "m.tif", params);
}

#[test]
fn open_guard_refuses_a_projected_raster_swapped_after_the_users_approval() {
    saved_item_refused("a_projected_raster", "raster.project", "p.tif", json!({"layer": "Dem", "crs": "EPSG:3857"}));
}

#[test]
fn open_guard_refuses_a_rasterized_layer_swapped_after_the_users_approval() {
    saved_item_refused("a_rasterized_layer", "raster.rasterize", "r.tif", json!({"layer": "training", "cellSize": 0.01}));
}

#[test]
fn open_guard_refuses_a_georeferenced_raster_swapped_after_the_users_approval() {
    let params = json!({"layer": "Dem", "transform": "similarity", "points": [[0, 0, 0, 1], [1, 1, 1, 0]]});
    saved_item_refused("a_georeferenced_raster", "raster.georeference", "g.tif", params);
}

/// A QGIS style beside a file, read under the run's guard once the file's folder is swapped for a
/// link into the plugin folder, is refused, and that refusal is what stops Add Data.
#[test]
fn open_guard_refuses_a_style_beside_a_file_swapped_after_admission() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_style_beside_a_file_swapped_after_admission") {
        return;
    }
    let swap = Swap::fresh("style-beside", "roads.geojson", GEOJSON.as_bytes());
    for dir in [&swap.folder, &swap.protected] {
        std::fs::write(dir.join("roads.qml"), "<qgis/>").unwrap();
    }
    let roots = vec![swap.protected.canonicalize().unwrap()];
    let guard = rustgis_data::open_guard::Guard::new(roots, std::slice::from_ref(&swap.file), YOURSELF);
    let path = swap.file.display().to_string();
    let read = || crate::cmd::qgis::read_style_beside(&path, true).map(|beside| crate::cmd::qgis::style_refused(&beside));
    assert_eq!(rustgis_data::open_guard::with_guard(Some(guard.clone()), read), Some(Ok(())));
    swap.swap();
    let style = swap.folder.join("roads.qml");
    let refusal = format!(
        "{} is in, or links into, RustGIS's own settings, data or plugin folders; use a file outside them, or {YOURSELF}",
        style.display()
    );
    assert_eq!(rustgis_data::open_guard::with_guard(Some(guard), read), Some(Err(refusal)));
}

/// A QGIS style linked into the plugin folder after the user approved adding the file beside it
/// stops the add, saying why: the file isn't added without it.
#[cfg(unix)]
#[test]
fn open_guard_refuses_a_style_linked_after_the_users_approval_and_adds_nothing() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_style_linked_after_the_users_approval_and_adds_nothing") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("style-linked", "roads.geojson", GEOJSON.as_bytes());
    let style = swap.protected.join("roads.qml");
    std::fs::write(&style, "<qgis/>").unwrap();
    let scope = assistant(AssistantAccess::Ask);
    let call = Call::command("layer.addData", json!({"path": swap.file}));
    let before = s.map().layers.len();
    let Outcome::NeedsApproval(approved) = s.review(&scope, &call) else { panic!("adding a file at Ask doesn't ask") };
    let linked = swap.folder.join("roads.qml");
    std::os::unix::fs::symlink(&style, &linked).unwrap();
    let error = s.run_permitted(scope, approved.allow(), &call).unwrap_err();
    assert!(error.contains(&format!("{} is in, or links into", linked.display())), "{error}");
    assert_eq!(s.map().layers.len(), before);
}

/// An MBTiles archive of one red picture tile, as its file holds it.
fn red_mbtiles() -> Vec<u8> {
    let path =
        std::env::temp_dir().join(format!("rustgis-open-guard-red-{}-{:?}.mbtiles", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_file(&path);
    let mut red = tiny_skia::Pixmap::new(256, 256).unwrap();
    red.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
    let c = rusqlite::Connection::open(&path).unwrap();
    c.execute_batch(
        "CREATE TABLE metadata (name text, value text); CREATE TABLE tiles (zoom_level integer, tile_column integer, tile_row integer, tile_data blob);
         INSERT INTO metadata VALUES ('name', 'Red'), ('format', 'png'), ('minzoom', '0'), ('maxzoom', '0');",
    )
    .unwrap();
    c.execute("INSERT INTO tiles VALUES (0, 0, 0, ?1)", [red.encode_png().unwrap()]).unwrap();
    drop(c);
    let bytes = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    bytes
}

/// The map drawn over the red tile until it is drawn or a tile error is said: its tile errors.
fn drawn_tiles(s: &mut Session) -> Vec<String> {
    s.run("map.goToXY", &json!({"lon": 10.0, "lat": 20.0, "scale": 50_000_000})).unwrap();
    let v = crate::render::View { width: 300.0, height: 200.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
    // A cold archive's first read, on a busy machine, can take a while.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        let r = crate::render::render(s.map_mut(), &v).unwrap();
        if !r.tile_errors.is_empty() || r.pixmap.pixel(150, 100).is_some_and(|p| p.red() > 200 && p.green() < 60) {
            return r.tile_errors;
        }
        crate::render::rustgis_tiles::cache::wait(std::time::Duration::from_millis(100));
    }
    panic!("the tile layer neither drew nor said why");
}

/// `name`'s file in the swap's folder linked into the plugin folder, as another process may: a
/// symbolic link to a file there on Unix, a junction to the folder (which any user can make) on
/// Windows.
fn link_into_plugins(swap: &Swap, name: &str) -> PathBuf {
    let at = swap.folder.join(name);
    #[cfg(unix)]
    {
        std::fs::write(swap.protected.join("settings.json"), "{}").unwrap();
        std::os::unix::fs::symlink(swap.protected.join("settings.json"), &at).unwrap();
    }
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&at).arg(&swap.protected).output().unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    }
    at
}

/// A tile archive added for the assistant at Full access, once the user approved it (an archive
/// asks: the files it reads, such as those SQLite keeps beside an MBTiles file, can't be listed),
/// as a tile layer.
fn approve_archive(s: &mut Session, swap: &Swap) {
    let scope = assistant(AssistantAccess::Full);
    let Outcome::NeedsApproval(approved) = s.review(&scope, &swap.add()) else { panic!("a tile archive asks at Full access") };
    s.run_permitted(scope, approved.allow(), &swap.add()).unwrap();
    assert_eq!(s.map().tiles.len(), 1, "added as a tile layer");
}

/// An MBTiles archive the user approved for the assistant keeps its run's guard: once a file
/// SQLite keeps beside it is linked into the plugin folder, the map drawn later, as the user sees
/// it, reads its tiles under that guard and is refused. The user's own archive still draws.
#[test]
fn open_guard_refuses_an_mbtiles_archive_drawn_after_its_companion_was_linked_since_the_users_approval() {
    if isolate_process_test(
        "tests::open_guard::open_guard_refuses_an_mbtiles_archive_drawn_after_its_companion_was_linked_since_the_users_approval",
    ) {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("mbtiles-draw", "red.mbtiles", &red_mbtiles());
    approve_archive(&mut s, &swap);
    let journal = link_into_plugins(&swap, "red.mbtiles-journal");
    let refusal = format!(
        "{} is in, or links into, RustGIS's own settings, data or plugin folders; use a file outside them, or {YOURSELF}",
        journal.display()
    );
    let errors = drawn_tiles(&mut s);
    assert!(errors.iter().any(|e| e.contains(&refusal)), "{errors:?}");
}

/// The same in a map in another projection, whose tile layers are drawn into a mosaic that is
/// warped into place.
#[test]
fn open_guard_refuses_an_mbtiles_archive_drawn_into_another_projection_after_its_companion_was_linked_since_the_users_approval() {
    if isolate_process_test(
        "tests::open_guard::open_guard_refuses_an_mbtiles_archive_drawn_into_another_projection_after_its_companion_was_linked_since_the_users_approval",
    ) {
        return;
    }
    let mut s = world();
    s.map_mut().projection = rustgis_map::Projection::Custom("robinson".into());
    let swap = Swap::fresh("mbtiles-mosaic", "red.mbtiles", &red_mbtiles());
    approve_archive(&mut s, &swap);
    let journal = link_into_plugins(&swap, "red.mbtiles-journal");
    let refusal = format!(
        "{} is in, or links into, RustGIS's own settings, data or plugin folders; use a file outside them, or {YOURSELF}",
        journal.display()
    );
    let errors = drawn_tiles(&mut s);
    assert!(errors.iter().any(|e| e.contains(&refusal)), "{errors:?}");
}

/// A PMTiles archive of one red picture tile, as its file holds it.
fn red_pmtiles() -> Vec<u8> {
    use crate::render::rustgis_tiles::pmtiles;
    let mut red = tiny_skia::Pixmap::new(256, 256).unwrap();
    red.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
    let new = pmtiles::NewArchive {
        tile_type: pmtiles::TileType::Png,
        gzipped_tiles: false,
        bounds: [-180.0, -85.0, 180.0, 85.0],
        metadata: json!({}),
    };
    pmtiles::write(vec![(0, 0, 0, red.encode_png().unwrap())], &new).unwrap()
}

/// A PMTiles archive the user approved for the assistant keeps its run's guard too: its folder
/// swapped for a link into the plugin folder since, the map drawn later reads it under that guard
/// and is refused.
#[test]
fn open_guard_refuses_a_pmtiles_archive_drawn_after_its_folder_was_swapped_since_the_users_approval() {
    if isolate_process_test(
        "tests::open_guard::open_guard_refuses_a_pmtiles_archive_drawn_after_its_folder_was_swapped_since_the_users_approval",
    ) {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("pmtiles-draw", "red.pmtiles", &red_pmtiles());
    approve_archive(&mut s, &swap);
    swap.swap();
    let errors = drawn_tiles(&mut s);
    assert!(errors.iter().any(|e| e.contains(&swap.refusal(YOURSELF))), "{errors:?}");
}

/// A tile archive approved for the assistant, its folder swapped since, is read under the guard
/// its layer kept by the user's later commands too: a field package leaves it out rather than copy
/// it, and exporting its tiles as a picture leaves them out and says why.
#[test]
fn open_guard_refuses_a_pmtiles_archive_packaged_for_the_field_or_exported_after_its_folder_was_swapped() {
    if isolate_process_test(
        "tests::open_guard::open_guard_refuses_a_pmtiles_archive_packaged_for_the_field_or_exported_after_its_folder_was_swapped",
    ) {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("pmtiles-later", "red.pmtiles", &red_pmtiles());
    approve_archive(&mut s, &swap);
    swap.swap();
    let (_, bytes) = crate::cmd::field::package(&mut s, &json!({"name": "Survey", "extent": [-20, -40, 60, 40]})).unwrap();
    let entries = rustgis_data::zip::read(&bytes).unwrap();
    assert!(!entries.iter().any(|(name, _)| name.ends_with("red.pmtiles")), "copied through the link");
    let out = std::env::temp_dir().join(format!("rustgis-open-guard-export-{}.tif", std::process::id()));
    // Written with the gap, and the refusal said as a warning, as a tile that failed is.
    let mark = s.notice_mark();
    s.run("share.exportRaster", &json!({"tiles": "red", "path": out, "bbox": [-20, -40, 60, 40], "zoom": 0})).unwrap();
    let _ = std::fs::remove_file(&out);
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|n| n.contains(&swap.refusal(YOURSELF))), "{said:?}");
}

/// A tile export is written under the open guard of the run that exports, not the one its layer
/// kept for its tiles: a layer an agent's run added, its guard binding only the archive, exported
/// under a guard binding the destination, that folder swapped for a link into the plugin folder
/// after the export's work was made, is refused. (An agent's export runs inline once approved, with
/// no moment to swap it; this is the export's work as it runs on its own thread.)
#[test]
fn open_guard_refuses_a_tile_export_whose_destination_was_swapped_after_its_admission() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_tile_export_whose_destination_was_swapped_after_its_admission") {
        return;
    }
    use rustgis_data::open_guard::{Guard, Kept, with_guard};
    let mut s = world();
    let archive = Swap::fresh("tile-export-out", "red.pmtiles", &red_pmtiles());
    s.run("layer.addData", &json!({"path": archive.file})).unwrap();
    assert_eq!(s.map().tiles.len(), 1, "added as a tile layer");
    let destination = Swap::new(&archive.root, &archive.root.join("out"), "notes.txt", b"");
    let roots = vec![destination.protected.clone(), std::fs::canonicalize(&destination.protected).unwrap()];
    // The layer keeps the guard of the run that added it, which binds its archive alone.
    let added = Guard::new(roots.clone(), std::slice::from_ref(&archive.file), YOURSELF);
    s.map_mut().tiles[0].open_guard = with_guard(Some(added), Kept::now);
    let out = destination.folder.join("red.tif");
    let p = json!({"tiles": "red", "path": out, "bbox": [-20, -40, 60, 40], "zoom": 0});
    let work = crate::cmd::tile_export::export_work(&s, &p, 0).unwrap();
    destination.swap();
    let export = Guard::new(roots, std::slice::from_ref(&out), YOURSELF);
    let Err(error) = with_guard(Some(export), work) else { panic!("written through the link") };
    assert!(error.contains(&refusal_at(&out, YOURSELF)), "{error}");
    assert!(!destination.protected.join("red.tif").exists(), "written into the plugin folder");
}

#[test]
fn open_guard_refuses_stac_download_whose_folder_was_swapped_after_its_admission() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_stac_download_whose_folder_was_swapped_after_its_admission") {
        return;
    }
    use rustgis_data::open_guard::{Guard, with_guard};
    let s = Session::new(Project::default());
    let root = Swap::fresh("stac-download-out", "dummy", b"");
    let destination = Swap::new(&root.root, &root.root.join("out"), "notes.txt", b"");
    let roots = vec![destination.protected.clone(), std::fs::canonicalize(&destination.protected).unwrap()];
    let p = json!({
        "items": [{"type": "Feature", "id": "s1", "collection": "c", "properties": {}, "assets": {"data": {"href": "https://example.org/a.tif"}}}],
        "folder": destination.folder,
    });
    assert_eq!(
        crate::cmd::exports::destination("stac.download", &p, None),
        Some(("folder", destination.folder.to_string_lossy().as_ref()))
    );
    let work = crate::cmd::stac_download::download_work(&s, &p).unwrap();
    destination.swap();
    let export = Guard::new(roots, std::slice::from_ref(&destination.folder), YOURSELF);
    let Err(error) = with_guard(Some(export), work) else { panic!("written through the link") };
    assert!(error.contains(&refusal_at(&destination.folder, YOURSELF)), "{error}");
}

/// A vector PMTiles archive of one park in the middle of the world, as its file holds it.
fn parks_pmtiles() -> Vec<u8> {
    use crate::render::rustgis_tiles::{mvt, pmtiles};
    let park = mvt::Feature {
        id: Some(3),
        kind: mvt::GeomKind::Polygon,
        geometry: vec![vec![[1024.0, 1024.0], [3072.0, 1024.0], [3072.0, 3072.0], [1024.0, 3072.0], [1024.0, 1024.0]]],
        props: vec![("name".into(), mvt::Value::String("Central".into()))],
    };
    let tile = mvt::encode(&mvt::Tile { layers: vec![mvt::Layer { name: "parks".into(), extent: 4096, features: vec![park] }] });
    let new = pmtiles::NewArchive {
        tile_type: pmtiles::TileType::Mvt,
        gzipped_tiles: false,
        bounds: [-180.0, -85.0, 180.0, 85.0],
        metadata: json!({"vector_layers": [{"id": "parks"}]}),
    };
    pmtiles::write(vec![(0, 0, 0, tile)], &new).unwrap()
}

/// Identify reads a vector tile archive's features under the guard its layer kept: one approved
/// for the assistant gives the user its park, and once its folder is swapped, none of its features.
#[test]
fn open_guard_refuses_a_vector_tile_archive_identified_after_its_folder_was_swapped() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_vector_tile_archive_identified_after_its_folder_was_swapped") {
        return;
    }
    use std::time::{Duration, Instant};
    let mut s = world();
    let swap = Swap::fresh("pmtiles-identify", "parks.pmtiles", &parks_pmtiles());
    approve_archive(&mut s, &swap);
    let url = s.map().tiles[0].url.clone();
    // Zoom 0, the park in the middle of the world.
    s.map_mut().camera.center = rustgis_geom::Coord::new(0.0, 0.0);
    s.map_mut().camera.res = 2.0 * 20_037_508.342_789_244 / 256.0;
    let identified = |s: &mut Session| s.run("identify", &json!({"lon": 1.0, "lat": 1.0})).unwrap().to_string().contains("Central");
    // Before the swap the archive and its tile arrive in the background, and the park is
    // identified: a cold archive's first read, on a busy machine, can take a while.
    let started = Instant::now();
    while !identified(&mut s) {
        assert!(started.elapsed() < Duration::from_secs(30), "the park was never identified");
        crate::render::rustgis_tiles::cache::wait(Duration::from_millis(100));
        std::thread::sleep(Duration::from_millis(10)); // test-wait: a read that failed leaves no fetch to wait on
    }
    let took = started.elapsed();
    // Read again from scratch once swapped, no read of it left open: given longer than it took,
    // nothing arrives.
    crate::render::rustgis_tiles::cache::wait(Duration::from_secs(10));
    crate::render::rustgis_tiles::cache::reload_archive(&url);
    swap.swap();
    let until = Instant::now() + (took * 3).max(Duration::from_secs(3));
    while Instant::now() < until {
        assert!(!identified(&mut s), "read through the link");
        std::thread::sleep(Duration::from_millis(10)); // test-wait: nothing arrives, so no event to wait on
    }
}

/// An MBTiles archive added as a tile layer by its path (Add Tile Layer), approved for the
/// assistant, is bound as Add Data's is: a companion linked in since is refused when it is drawn.
#[test]
fn open_guard_refuses_an_mbtiles_archive_added_as_tiles_drawn_after_its_companion_was_linked() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_an_mbtiles_archive_added_as_tiles_drawn_after_its_companion_was_linked")
    {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("mbtiles-tiles", "red.mbtiles", &red_mbtiles());
    let call = Call::command("map.addTiles", json!({"url": swap.file, "name": "red", "top": true}));
    let scope = assistant(AssistantAccess::Full);
    let Outcome::NeedsApproval(approved) = s.review(&scope, &call) else { panic!("a local archive asks at Full access") };
    s.run_permitted(scope, approved.allow(), &call).unwrap();
    let journal = link_into_plugins(&swap, "red.mbtiles-journal");
    let refusal = format!(
        "{} is in, or links into, RustGIS's own settings, data or plugin folders; use a file outside them, or {YOURSELF}",
        journal.display()
    );
    let errors = drawn_tiles(&mut s);
    assert!(errors.iter().any(|e| e.contains(&refusal)), "{errors:?}");
}

/// Add Tile Layer's admission binds the archive or style file it names (#4005) without asking
/// otherwise than before: one outside RustGIS's own folders asks as it did, since the files it
/// reads can't all be listed, and a web address runs as it did. Only a file in, or linking into,
/// those folders asks for that reason now, naming it.
#[test]
fn add_tile_layer_binds_the_file_it_names_and_asks_as_before() {
    if isolate_process_test("tests::open_guard::add_tile_layer_binds_the_file_it_names_and_asks_as_before") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("add-tiles-admission", "red.mbtiles", &red_mbtiles());
    let style = swap.folder.join("style.json");
    std::fs::write(&style, RED_STYLE).unwrap();
    let full = assistant(AssistantAccess::Full);
    let add = |url: &Path| Call::command("map.addTiles", json!({"url": url}));
    for url in [&swap.file, &style] {
        let error = s.run_scoped(full.clone(), &add(url)).unwrap_err();
        assert!(error.contains("RustGIS can't list every file it would read or write before it runs"), "{error}");
    }
    let web = json!({"url": "https://example.com/{z}/{x}/{y}.png"});
    assert_eq!(crate::cmd::tiles::added_file(&web), None, "a web address binds no file");
    // Each file is bound as its reader opens it: SQLite and the PMTiles reader open an archive's
    // `file://` address as written, the style reader its percent-decoded path.
    let bound = |url: &str| crate::cmd::tiles::added_file(&json!({ "url": url })).unwrap();
    assert_eq!(bound("file:///data/a%20b/x.mbtiles"), Path::new("/data/a%20b/x.mbtiles"));
    assert_eq!(bound("file:///data/a%20b/x.pmtiles"), Path::new("/data/a%20b/x.pmtiles"));
    assert_eq!(bound("file:///data/a%20b/style.json"), Path::new("/data/a b/style.json"));
    s.run_scoped(full.clone(), &Call::command("map.addTiles", web)).unwrap();
    assert_eq!(s.map().tiles.len(), 1);
    swap.swap();
    let error = s.run_scoped(full, &add(&swap.file)).unwrap_err();
    assert!(error.contains(&swap.refusal(YOURSELF)), "{error}");
}

/// A MapLibre style drawing the map red, with nothing else to read.
const RED_STYLE: &str =
    r##"{"version": 8, "sources": {}, "layers": [{"id": "red", "type": "background", "paint": {"background-color": "#ff0000"}}]}"##;

/// A style file on this computer that the user approved for the assistant is read again as the
/// map is drawn (each minute, and after Reload Web Layers), under the guard its layer kept: its
/// folder swapped for a link into the plugin folder since, that read is refused.
#[test]
fn open_guard_refuses_a_style_file_read_again_after_its_folder_was_swapped_since_the_users_approval() {
    if isolate_process_test(
        "tests::open_guard::open_guard_refuses_a_style_file_read_again_after_its_folder_was_swapped_since_the_users_approval",
    ) {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("style-draw", "style.json", RED_STYLE.as_bytes());
    let call = Call::command("map.addTiles", json!({"url": swap.file, "top": true}));
    let scope = assistant(AssistantAccess::Full);
    let Outcome::NeedsApproval(approved) = s.review(&scope, &call) else { panic!("a style file asks at Full access") };
    s.run_permitted(scope, approved.allow(), &call).unwrap();
    assert!(drawn_tiles(&mut s).is_empty(), "the style draws before the swap");
    swap.swap();
    s.run("map.reloadWebLayers", &json!({})).unwrap();
    let errors = drawn_tiles(&mut s);
    assert!(errors.iter().any(|e| e.contains(&swap.refusal(YOURSELF))), "{errors:?}");
}

/// Unchanged: the user's own MBTiles archive, a file beside it linked anywhere, still draws.
#[test]
fn open_guard_leaves_the_users_own_mbtiles_archive_drawn_with_a_linked_companion() {
    if isolate_process_test("tests::open_guard::open_guard_leaves_the_users_own_mbtiles_archive_drawn_with_a_linked_companion") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("mbtiles-user", "red.mbtiles", &red_mbtiles());
    s.run("layer.addData", &json!({"path": swap.file})).unwrap();
    // Its `-shm`, which a database in rollback mode never opens. On Unix SQLite opens a `-wal` or
    // `-journal` that is there (to recover from it) with `O_NOFOLLOW`, so one that is a link fails
    // to open with SQLite's own error, the user's or not.
    link_into_plugins(&swap, "red.mbtiles-shm");
    let errors = drawn_tiles(&mut s);
    assert!(errors.is_empty(), "{errors:?}");
}

/// A tile layer repaired to another archive keeps the open guard of the run that named it, as a
/// raster relinked does; repaired to its own file, the one it had.
#[test]
fn open_guard_kept_by_a_tile_layer_repaired_to_another_archive_is_the_runs_that_named_it() {
    if isolate_process_test("tests::open_guard::open_guard_kept_by_a_tile_layer_repaired_to_another_archive_is_the_runs_that_named_it") {
        return;
    }
    use rustgis_data::open_guard::Kept;
    let mut s = world();
    let swap = Swap::fresh("mbtiles-repair", "red.mbtiles", &red_mbtiles());
    let mine = swap.root.join("mine").join("old.mbtiles");
    std::fs::create_dir_all(mine.parent().unwrap()).unwrap();
    std::fs::write(&mine, red_mbtiles()).unwrap();
    s.run("layer.addData", &json!({"path": mine})).unwrap();
    assert_eq!(s.map().tiles.len(), 1, "added as a tile layer");
    let repaired = |s: &mut Session, path: &Path| {
        let scope = assistant(AssistantAccess::Full);
        let repair = Call::command("map.repairTiles", json!({"index": 0, "path": path}));
        let Outcome::NeedsApproval(approved) = s.review(&scope, &repair) else { panic!("repairing a tile archive asks at Full access") };
        s.run_permitted(scope, approved.allow(), &repair).unwrap();
        s.map().tiles[0].open_guard.clone()
    };
    assert_eq!(repaired(&mut s, &mine), Kept::default(), "the user's layer repaired to its own file keeps none");
    let agents = repaired(&mut s, &swap.file);
    assert_ne!(agents, Kept::default(), "the user's layer repaired by the assistant to another archive");
    assert_eq!(repaired(&mut s, &swap.file), agents, "the assistant's layer repaired to its own file keeps its own");
    s.run("map.repairTiles", &json!({"index": 0, "path": mine})).unwrap();
    assert_eq!(s.map().tiles[0].open_guard, Kept::default(), "repaired by the user to another archive");
}

/// At Ask, an add whose Shapefile part or QGIS style beside the file links into RustGIS's own
/// folders asks as any add does, and once approved is refused as it opens that part, adding
/// nothing: only the file the call names runs unguarded under the user's approval. A Shapefile
/// whose parts are all ordinary files is added once approved, and so is one that is itself in a
/// protected folder, as it was before its parts were listed.
#[cfg(unix)]
#[test]
fn open_guard_refuses_a_protected_part_of_an_approved_add() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_protected_part_of_an_approved_add") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("protected-part", "sites.geojson", GEOJSON.as_bytes());
    let shp = swap.folder.join("cities.shp");
    s.run("share.exportLayer", &json!({"layer": "Cities", "path": shp})).unwrap();
    let scope = assistant(AssistantAccess::Ask);
    let add = |path: &Path| Call::command("layer.addData", json!({"path": path}));
    let before = s.map().layers.len();
    let Outcome::NeedsApproval(approved) = s.review(&scope, &add(&shp)) else { panic!("adding a Shapefile at Ask doesn't ask") };
    s.run_permitted(scope.clone(), approved.allow(), &add(&shp)).unwrap();
    assert_eq!(s.map().layers.len(), before + 1);
    // The Shapefile's .dbf, and the style beside the GeoJSON file, made links into the plugin folder.
    let (dbf, qml) = (swap.folder.join("cities.dbf"), swap.folder.join("sites.qml"));
    std::fs::copy(&dbf, swap.protected.join("cities.dbf")).unwrap();
    std::fs::remove_file(&dbf).unwrap();
    std::os::unix::fs::symlink(swap.protected.join("cities.dbf"), &dbf).unwrap();
    std::fs::write(swap.protected.join("sites.qml"), "<qgis/>").unwrap();
    std::os::unix::fs::symlink(swap.protected.join("sites.qml"), &qml).unwrap();
    for (path, part) in [(&shp, &dbf), (&swap.file, &qml)] {
        let before = s.map().layers.len();
        let Outcome::NeedsApproval(approved) = s.review(&scope, &add(path)) else { panic!("{} doesn't ask", path.display()) };
        let error = s.run_permitted(scope.clone(), approved.allow(), &add(path)).unwrap_err();
        assert!(error.contains(&format!("{} is in, or links into", part.display())), "{error}");
        assert_eq!(s.map().layers.len(), before, "{}", path.display());
    }
    // A Shapefile that is itself in the plugin folder decides alone, as before its parts were
    // listed: it asks at every level, and the user's approval adds it, parts and all.
    let inside = swap.protected.join("towns.shp");
    s.run("share.exportLayer", &json!({"layer": "Cities", "path": inside})).unwrap();
    let before = s.map().layers.len();
    let full = assistant(AssistantAccess::Full);
    let Outcome::NeedsApproval(approved) = s.review(&full, &add(&inside)) else { panic!("a protected Shapefile doesn't ask") };
    s.run_permitted(full, approved.allow(), &add(&inside)).unwrap();
    assert_eq!(s.map().layers.len(), before + 1);
}

/// Writes `Cities` as a Shapefile at `path`, then adds it read in place under `name`.
#[cfg(unix)]
fn add_streamed_shapefile(s: &mut Session, path: &Path, name: &str) {
    s.run("share.exportLayer", &json!({"layer": "Cities", "path": path})).unwrap();
    s.run("layer.addData", &json!({"path": path, "name": name, "stream": true, "qgisStyle": false})).unwrap();
    assert!(s.map().layer_by_name(name).is_some_and(rustgis_map::Layer::is_streamed));
}

/// Runs `call` once the user approves it at Ask access.
#[cfg(unix)]
fn run_approved(s: &mut Session, call: &Call) -> CmdResult {
    let scope = assistant(AssistantAccess::Ask);
    let Outcome::NeedsApproval(approved) = s.review(&scope, call) else { panic!("the file operation doesn't ask at Ask access") };
    s.run_permitted(scope, approved.allow(), call).map_err(String::from)
}

/// A whole read names its linked source, so an approved read refuses a protected Shapefile part.
/// Export Features to GeoJSON was refused before that too, because its destination is its named
/// file; a Shapefile destination now keeps the same guard, and all commands run with ordinary parts.
#[cfg(unix)]
#[test]
fn open_guard_refuses_a_protected_part_of_an_approved_whole_read() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_protected_part_of_an_approved_whole_read") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("protected-whole-part", "sites.geojson", GEOJSON.as_bytes());
    let (protected, ordinary) = (swap.folder.join("protected.shp"), swap.folder.join("ordinary.shp"));
    add_streamed_shapefile(&mut s, &protected, "Protected part");
    add_streamed_shapefile(&mut s, &ordinary, "Ordinary parts");
    for layer in ["Protected part", "Ordinary parts"] {
        s.run("labels.field", &json!({"layer": layer, "field": "name"})).unwrap();
    }

    let dbf = protected.with_extension("dbf");
    std::fs::copy(&dbf, swap.protected.join("protected.dbf")).unwrap();
    std::fs::remove_file(&dbf).unwrap();
    std::os::unix::fs::symlink(swap.protected.join("protected.dbf"), &dbf).unwrap();
    let refused_out = swap.folder.join("refused.geojson");
    let refused_shp = swap.folder.join("refused.shp");
    let before = s.map().layers.len();
    let results = [
        Call::command("share.exportLayer", json!({"layer": "Protected part", "path": refused_out})),
        Call::command("share.exportLayer", json!({"layer": "Protected part", "path": refused_shp})),
        Call::command("labels.convert", json!({"layer": "Protected part"})),
        Call::command("layer.loadAll", json!({"layer": "Protected part"})),
    ]
    .map(|call| run_approved(&mut s, &call));
    assert_eq!(
        results.each_ref().map(Result::is_err),
        [true, true, true, true],
        "refused: share.exportLayer to GeoJSON and Shapefile, labels.convert, layer.loadAll"
    );
    for result in results {
        let error = result.unwrap_err();
        assert!(error.contains(&format!("{} is in, or links into", dbf.display())), "{error}");
    }
    assert!(!refused_out.exists(), "the refused export wrote its destination");
    assert!(!refused_shp.exists(), "the refused Shapefile export wrote its destination");
    assert_eq!(s.map().layers.len(), before, "the refused conversion added a layer");
    assert!(s.map().layer_by_name("Protected part").is_some_and(rustgis_map::Layer::is_streamed));

    let ordinary_out = swap.folder.join("ordinary.geojson");
    let ordinary_shp = swap.folder.join("ordinary-out.shp");
    run_approved(&mut s, &Call::command("share.exportLayer", json!({"layer": "Ordinary parts", "path": ordinary_out}))).unwrap();
    run_approved(&mut s, &Call::command("share.exportLayer", json!({"layer": "Ordinary parts", "path": ordinary_shp}))).unwrap();
    run_approved(&mut s, &Call::command("labels.convert", json!({"layer": "Ordinary parts"}))).unwrap();
    run_approved(&mut s, &Call::command("layer.loadAll", json!({"layer": "Ordinary parts"}))).unwrap();
    assert!(ordinary_out.is_file());
    assert!(ordinary_shp.is_file());
    assert_eq!(s.map().layers.len(), before + 1);
    assert!(!s.map().layer_by_name("Ordinary parts").is_some_and(rustgis_map::Layer::is_streamed));
}

/// Convert To Annotation has the same file access decisions as Load All for a linked layer,
/// and a conversion of a layer in memory reads no file, so it asks at no level.
#[cfg(unix)]
#[test]
fn labels_convert_whole_read_matches_load_all_access() {
    if isolate_process_test("tests::open_guard::labels_convert_whole_read_matches_load_all_access") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("whole-read-access", "sites.geojson", GEOJSON.as_bytes());
    add_streamed_shapefile(&mut s, &swap.folder.join("cities.shp"), "Linked cities");
    s.run("project.saveAs", &json!({"path": swap.folder.join("atlas.rgis")})).unwrap();
    let ask = assistant(AssistantAccess::Ask);
    let project = assistant(AssistantAccess::ProjectFolder);
    let full = assistant(AssistantAccess::Full);
    for command in ["layer.loadAll", "labels.convert"] {
        let linked = Call::command(command, json!({"layer": "Linked cities"}));
        assert!(matches!(s.review(&ask, &linked), Outcome::NeedsApproval(_)), "{command} at Ask");
        assert!(matches!(s.review(&project, &linked), Outcome::NeedsApproval(_)), "{command} at Project folder");
        assert!(matches!(s.review(&full, &linked), Outcome::Allowed), "{command} at Full");
    }
    let memory = Call::command("labels.convert", json!({"layer": "Cities"}));
    for scope in [&ask, &project, &full] {
        assert!(matches!(s.review(scope, &memory), Outcome::Allowed), "a conversion in memory asks");
    }
}

/// A Shapefile whose named source is protected decides alone for Load All, so its approved read
/// works. An export still guards the separately bound source and refuses it as it opens it.
#[cfg(unix)]
#[test]
fn an_approved_whole_read_of_a_protected_source_still_works() {
    if isolate_process_test("tests::open_guard::an_approved_whole_read_of_a_protected_source_still_works") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("protected-whole-source", "sites.geojson", GEOJSON.as_bytes());
    let shp = swap.protected.join("cities.shp");
    add_streamed_shapefile(&mut s, &shp, "Protected source");
    let out = swap.folder.join("protected-source.shp");
    let error = run_approved(&mut s, &Call::command("share.exportLayer", json!({"layer": "Protected source", "path": out}))).unwrap_err();
    assert!(error.contains(&format!("{} is in, or links into", shp.display())), "{error}");
    assert!(!out.exists());
    run_approved(&mut s, &Call::command("layer.loadAll", json!({"layer": "Protected source"}))).unwrap();
    assert!(!s.map().layer_by_name("Protected source").is_some_and(rustgis_map::Layer::is_streamed));
}

/// Approving a file in RustGIS's own folders, or one that links into them, lets its own parts
/// there be read with it. A part that links to another file of theirs isn't one the user was asked
/// about, so it is refused and nothing is added (#5119).
#[cfg(unix)]
#[test]
fn open_guard_refuses_a_linked_part_of_an_approved_protected_file() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_linked_part_of_an_approved_protected_file") {
        return;
    }
    use std::os::unix::fs::symlink;
    let mut s = world();
    let swap = Swap::fresh("approved-protected-parts", "sites.geojson", GEOJSON.as_bytes());
    let own = swap.protected.join("cities.shp");
    s.run("share.exportLayer", &json!({"layer": "Cities", "path": own})).unwrap();
    std::fs::write(swap.protected.join("token.json"), "secret").unwrap();
    // The same file, reached by links with a name of their own.
    let linked = swap.folder.join("towns.shp");
    for part in ["shp", "shx", "dbf"] {
        symlink(own.with_extension(part), linked.with_extension(part)).unwrap();
    }
    // One of its parts is kept in a folder below.
    std::fs::create_dir_all(swap.protected.join("below")).unwrap();
    std::fs::copy(own.with_extension("prj"), swap.protected.join("below/cities.prj")).unwrap();
    symlink(swap.protected.join("below/cities.prj"), linked.with_extension("prj")).unwrap();
    let add = |path: &Path| Call::command("layer.addData", json!({"path": path, "qgisStyle": false}));
    for path in [&own, &linked] {
        let before = s.map().layers.len();
        run_approved(&mut s, &add(path)).unwrap();
        assert_eq!(s.map().layers.len() - before, 1, "{}", path.display());
    }
    for path in [&linked, &own] {
        let (before, dbf) = (s.map().layers.len(), path.with_extension("dbf"));
        std::fs::remove_file(&dbf).unwrap();
        symlink(swap.protected.join("token.json"), &dbf).unwrap();
        let error = run_approved(&mut s, &add(path)).unwrap_err();
        assert!(error.contains(&refusal_at(&dbf, YOURSELF)), "{error}");
        assert_eq!(s.map().layers.len(), before);
    }
}

/// The approval of a file that links into RustGIS's own folders is for where it led then: led to
/// another file of theirs before the run, of whatever name and place, it is refused.
#[cfg(unix)]
#[test]
fn open_guard_refuses_an_approved_protected_file_led_elsewhere_since() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_an_approved_protected_file_led_elsewhere_since") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("approved-protected-moved", "roads.geojson", GEOJSON.as_bytes());
    std::fs::create_dir_all(swap.protected.join("below")).unwrap();
    for other in ["other.geojson", "roads.json", "below/roads.geojson"] {
        std::fs::write(swap.protected.join(other), GEOJSON).unwrap();
    }
    let lead = |to: &str| {
        std::fs::remove_file(&swap.file).unwrap();
        std::os::unix::fs::symlink(swap.protected.join(to), &swap.file).unwrap();
    };
    let (scope, before) = (assistant(AssistantAccess::Full), s.map().layers.len());
    for (approved_at, then) in
        [("roads.geojson", "other.geojson"), ("roads.geojson", "roads.json"), ("roads.geojson", "below/roads.geojson")]
    {
        lead(approved_at);
        let Outcome::NeedsApproval(approved) = s.review(&scope, &swap.add()) else { panic!("{approved_at} asks at Full access") };
        lead(then);
        let error = s.run_permitted(scope.clone(), approved.allow(), &swap.add()).map_err(String::from).unwrap_err();
        assert!(error.contains(&swap.refusal(YOURSELF)), "{approved_at} to {then}: {error}");
        assert_eq!(s.map().layers.len(), before);
    }
}

/// Approving a protected destination of an export doesn't let through the protected file it reads,
/// though the two are in one folder.
#[cfg(unix)]
#[test]
fn open_guard_refuses_a_protected_source_beside_an_approved_destination() {
    if isolate_process_test("tests::open_guard::open_guard_refuses_a_protected_source_beside_an_approved_destination") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("protected-both", "sites.geojson", GEOJSON.as_bytes());
    let source = swap.protected.join("private.shp");
    add_streamed_shapefile(&mut s, &source, "Private");
    // Not even when it is called as the destination is.
    for name in ["out.shp", "out.geojson", "private.geojson"] {
        let out = swap.protected.join(name);
        let error = run_approved(&mut s, &Call::command("share.exportLayer", json!({"layer": "Private", "path": out}))).unwrap_err();
        assert!(error.contains(&refusal_at(&source, YOURSELF)), "{name}: {error}");
        assert!(!out.exists());
    }
    // Nor what a map draws, listed with the picture's path.
    let mark = s.notice_mark();
    let ran = run_approved(&mut s, &Call::command("share.exportMap", json!({"path": swap.protected.join("private.png")})));
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).chain(ran.err()).collect();
    assert!(said.iter().any(|text| text.contains(&refusal_at(&source, YOURSELF))), "{said:?}");
}

/// Export Features leaves its destination as the named file, so an approved protected destination
/// is still written.
#[cfg(unix)]
#[test]
fn an_approved_export_to_a_protected_destination_still_writes() {
    if isolate_process_test("tests::open_guard::an_approved_export_to_a_protected_destination_still_writes") {
        return;
    }
    let mut s = world();
    let swap = Swap::fresh("protected-export-destination", "sites.geojson", GEOJSON.as_bytes());
    let out = swap.protected.join("cities.geojson");
    run_approved(&mut s, &Call::command("share.exportLayer", json!({"layer": "Cities", "path": out}))).unwrap();
    assert!(out.is_file());
}
