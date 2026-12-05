//! Recent Projects on the Project › Start page (#2734): kept as the `recent_projects` preference,
//! drawn on the desktop only, opened through the same path as Open.
use egui::accesskit::Role;
use egui_kittest::kittest::Queryable;
use rustgis_ui_egui::{RustGisApp, Services};
use serde_json::json;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

type Store = Arc<Mutex<HashMap<String, String>>>;
type Harness<'a> = egui_kittest::Harness<'a, RustGisApp>;

fn services(store: &Store) -> Services {
    let (load, save) = (store.clone(), store.clone());
    Services {
        load_pref: Some(Box::new(move |k| load.lock().unwrap().get(k).cloned())),
        save_pref: Some(Box::new(move |k, v| {
            save.lock().unwrap().insert(k.to_string(), v.to_string());
        })),
        ..Default::default()
    }
}

/// A folder removed however the test ends.
struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rustgis-recent-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Folder(dir)
    }
    fn file(&self, name: &str) -> String {
        self.0.join(name).display().to_string()
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn pref(store: &Store) -> Option<String> {
    store.lock().unwrap().get("recent_projects").cloned()
}

fn start_page(app: RustGisApp) -> Harness<'static> {
    let mut app = app;
    app.ui.backstage = true;
    let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1800.0, 1000.0)).with_max_steps(64).build_ui_state(
        |ui, app: &mut RustGisApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.step();
    h
}

fn said(h: &Harness, needle: &str) -> bool {
    h.state().session.notices.iter().any(|n| n.error && n.text.contains(needle))
}

#[test]
fn opened_and_saved_projects_are_listed_newest_first_and_kept() {
    let dir = Folder::new("list");
    let store = Store::default();
    let mut app = RustGisApp::with_sample().with_services(services(&store));
    for name in ["a.rgis", "b.rgis", "c.rgis"] {
        app.run("project.saveAs", json!({"path": dir.file(name)})).unwrap();
    }
    assert_eq!(pref(&store), Some(format!("{}\n{}\n{}", dir.file("c.rgis"), dir.file("b.rgis"), dir.file("a.rgis"))));
    // Opening one puts it first.
    app.run("project.open", json!({"path": dir.file("a.rgis")})).unwrap();
    assert_eq!(pref(&store), Some(format!("{}\n{}\n{}", dir.file("a.rgis"), dir.file("c.rgis"), dir.file("b.rgis"))));
    // A save that doesn't go through `run` (the MCP relay, the Assistant) counts once a frame sees it.
    app.session.run("project.saveAs", &json!({"path": dir.file("d.rgis")})).unwrap();
    app.logic(&egui::Context::default());
    assert!(pref(&store).is_some_and(|p| p.starts_with(&dir.file("d.rgis"))), "{:?}", pref(&store));
    // Kept for the next run, which shows them on the Start page.
    let h = start_page(RustGisApp::with_sample().with_services(services(&store)));
    for name in ["d.rgis", "a.rgis", "c.rgis", "b.rgis"] {
        assert!(h.query_by_role_and_label(Role::Button, name).is_some(), "{name} is listed");
    }
    assert!(h.state().session.path.is_none(), "nothing is opened at start-up");
}

#[test]
fn a_missing_project_says_so_and_leaves_the_list_and_a_present_one_opens_quietly() {
    let dir = Folder::new("gone");
    let store = Store::default();
    let mut app = RustGisApp::with_sample().with_services(services(&store));
    for name in ["a.rgis", "b.rgis", "c.rgis"] {
        app.run("project.saveAs", json!({"path": dir.file(name)})).unwrap();
    }
    std::fs::remove_file(dir.file("b.rgis")).unwrap();
    let mut h = start_page(RustGisApp::with_sample().with_services(services(&store)));
    h.get_by_role_and_label(Role::Button, "b.rgis").click();
    h.step();
    h.step();
    assert!(said(&h, "b.rgis"), "{:?}", h.state().session.notices);
    assert_eq!(pref(&store), Some(format!("{}\n{}", dir.file("c.rgis"), dir.file("a.rgis"))));
    assert!(h.state().ui.backstage && h.state().session.path.is_none());
    // A project that is there opens, with no such notice.
    let before = h.state().session.notices.len();
    h.get_by_role_and_label(Role::Button, "a.rgis").click();
    h.step();
    h.step();
    assert_eq!(h.state().session.path, Some(PathBuf::from(dir.file("a.rgis"))));
    assert!(!h.state().ui.backstage);
    assert!(!h.state().session.notices[before..].iter().any(|n| n.text.contains("no longer there")));
}

#[test]
fn remove_takes_one_entry_off_the_list() {
    let dir = Folder::new("remove");
    let store = Store::default();
    let mut app = RustGisApp::with_sample().with_services(services(&store));
    for name in ["a.rgis", "b.rgis"] {
        app.run("project.saveAs", json!({"path": dir.file(name)})).unwrap();
    }
    let mut h = start_page(RustGisApp::with_sample().with_services(services(&store)));
    h.get_by_role_and_label(Role::Button, "Remove b.rgis from Recent Projects").click();
    h.step();
    h.step();
    assert_eq!(pref(&store), Some(dir.file("a.rgis")));
    assert!(h.query_by_role_and_label(Role::Button, "b.rgis").is_none());
    assert!(h.state().session.path.is_none(), "Remove opens nothing");
}

#[test]
fn a_hostile_list_is_cut_to_ten_project_files_and_opens_nothing() {
    let store = Store::default();
    let mut lines = vec!["notes.txt".to_string(), String::new(), "  ".to_string(), format!("/nowhere/{}.rgis", "x".repeat(5000))];
    for i in 0..60 {
        lines.push(format!("/nowhere/p{}.rgis", i % 15));
    }
    store.lock().unwrap().insert("recent_projects".into(), lines.join("\n"));
    let mut h = start_page(RustGisApp::with_sample().with_services(services(&store)));
    h.step();
    assert_eq!(h.query_all_by_label_contains("from Recent Projects").count(), 10);
    assert!(h.state().session.path.is_none());
}

#[test]
fn the_browser_records_and_shows_nothing() {
    let dir = Folder::new("web");
    let store = Store::default();
    let opened = Services { open_async: Some(Box::new(|_| {})), ..services(&store) };
    let mut app = RustGisApp::with_sample().with_services(opened);
    app.run("project.saveAs", json!({"path": dir.file("a.rgis")})).unwrap();
    assert_eq!(pref(&store), None);
    let h = start_page(app);
    assert!(h.query_by_label("Recent Projects").is_none());
}

#[test]
fn a_removed_project_returns_when_saved_or_opened_again_even_at_the_same_path() {
    let dir = Folder::new("again");
    let store = Store::default();
    let mut app = RustGisApp::with_sample().with_services(services(&store));
    for name in ["a.rgis", "b.rgis"] {
        app.run("project.saveAs", json!({"path": dir.file(name)})).unwrap();
    }
    let mut h = start_page(app);
    // b is the open project and the top entry: Remove, then Save (the path doesn't change).
    h.get_by_role_and_label(Role::Button, "Remove b.rgis from Recent Projects").click();
    h.step();
    h.step();
    assert_eq!(pref(&store), Some(dir.file("a.rgis")));
    h.state_mut().run("project.save", json!({})).unwrap();
    assert_eq!(pref(&store), Some(format!("{}\n{}", dir.file("b.rgis"), dir.file("a.rgis"))));
    // And opening the open project's file again.
    h.step();
    h.get_by_role_and_label(Role::Button, "Remove b.rgis from Recent Projects").click();
    h.step();
    h.step();
    assert_eq!(pref(&store), Some(dir.file("a.rgis")));
    h.state_mut().run("project.open", json!({"path": dir.file("b.rgis")})).unwrap();
    assert_eq!(pref(&store), Some(format!("{}\n{}", dir.file("b.rgis"), dir.file("a.rgis"))));
}

#[cfg(unix)]
#[test]
fn a_project_that_cant_be_read_is_not_said_to_be_gone_and_stays_listed() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Folder::new("denied");
    let store = Store::default();
    let mut app = RustGisApp::with_sample().with_services(services(&store));
    let locked = dir.0.join("locked");
    std::fs::create_dir_all(&locked).unwrap();
    let project = locked.join("p.rgis").display().to_string();
    app.run("project.saveAs", json!({"path": project})).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let mut h = start_page(RustGisApp::with_sample().with_services(services(&store)));
    h.get_by_role_and_label(Role::Button, "p.rgis").click();
    h.step();
    h.step();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!h.state().session.notices.iter().any(|n| n.text.contains("no longer there")), "{:?}", h.state().session.notices);
    assert_eq!(pref(&store), Some(project), "the entry stays");
}
