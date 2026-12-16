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

/// The Start page listing b.rgis, then a.rgis, both in `dir`.
fn two_projects(dir: &Folder, store: &Store) -> Harness<'static> {
    let mut app = RustGisApp::with_sample().with_services(services(store));
    for name in ["a.rgis", "b.rgis"] {
        app.run("project.saveAs", json!({"path": dir.file(name)})).unwrap();
    }
    start_page(RustGisApp::with_sample().with_services(services(store)))
}

/// Just left of b.rgis's Remove button: in its row, far from its name.
fn far_from_the_name(h: &Harness) -> egui::Pos2 {
    h.get_by_role_and_label(Role::Button, "Remove b.rgis from Recent Projects").rect().left_center() - egui::vec2(20.0, 0.0)
}

/// The wide filled rectangles drawn across the middle of b.rgis's row: their fill and outline.
fn highlights(h: &Harness) -> Vec<(egui::Color32, egui::Stroke)> {
    let at = far_from_the_name(h);
    let shapes = h.output().shapes.iter().filter_map(|s| match &s.shape {
        egui::Shape::Rect(r) if r.rect.contains(at) && r.rect.height() < 40.0 && r.rect.width() > 400.0 => Some((r.fill, r.stroke)),
        _ => None,
    });
    shapes.collect()
}

#[test]
fn a_click_anywhere_on_a_row_opens_its_project() {
    let dir = Folder::new("row");
    let mut h = two_projects(&dir, &Store::default());
    let at = far_from_the_name(&h);
    h.hover_at(at);
    h.drag_at(at);
    h.drop_at(at);
    h.step();
    h.step();
    assert_eq!(h.state().session.path, Some(PathBuf::from(dir.file("b.rgis"))));
}

#[test]
fn a_row_highlights_under_the_pointer_and_not_for_a_click_on_remove() {
    let dir = Folder::new("highlight");
    let mut h = two_projects(&dir, &Store::default());
    let t = rustgis_ui_egui::theme::Tokens::get(&h.ctx);
    assert_eq!(highlights(&h), [], "at rest");
    let at = far_from_the_name(&h);
    h.hover_at(at);
    h.run_steps(2);
    assert_eq!(highlights(&h), [(t.hover, egui::Stroke::NONE)]);
    h.drag_at(at);
    h.step();
    assert_eq!(highlights(&h), [(t.pressed, egui::Stroke::NONE)], "while pressed");
    // Let go elsewhere, so nothing opens; then over Remove, which a click there is for.
    let away = egui::pos2(at.x, 5.0);
    h.hover_at(away);
    h.drop_at(away);
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Remove b.rgis from Recent Projects").hover();
    h.run_steps(2);
    assert_eq!(highlights(&h), [], "over Remove");
    assert!(h.state().session.path.is_none());
}

#[test]
fn a_row_shows_the_keyboard_focus_and_opens_with_enter() {
    let dir = Folder::new("focus");
    let mut h = two_projects(&dir, &Store::default());
    let t = rustgis_ui_egui::theme::Tokens::get(&h.ctx);
    h.get_by_role_and_label(Role::Button, "b.rgis").focus();
    h.run_steps(2);
    assert_eq!(highlights(&h), [(t.hover, egui::Stroke::new(1.0, t.accent))]);
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert_eq!(h.state().session.path, Some(PathBuf::from(dir.file("b.rgis"))));
}

#[test]
fn a_name_too_long_for_its_row_stays_off_remove_and_shows_its_path_under_the_pointer() {
    let store = Store::default();
    let long = format!("/nowhere/{}.rgis", "x".repeat(200));
    store.lock().unwrap().insert("recent_projects".into(), format!("{long}\n/nowhere/short.rgis"));
    let mut h = start_page(RustGisApp::with_sample().with_services(services(&store)));
    h.set_size(egui::vec2(900.0, 1000.0));
    h.run_steps(2);
    let removes: Vec<_> = h.query_all_by_label_contains("from Recent Projects").map(|n| n.rect()).collect();
    assert_eq!(removes.len(), 2);
    for s in &h.output().shapes {
        let egui::Shape::Text(text) = &s.shape else { continue };
        let seen = text.visual_bounding_rect().intersect(s.clip_rect);
        if text.galley.text() != "Remove" && seen.is_positive() {
            assert!(removes.iter().all(|r| !r.shrink(1.0).intersects(seen)), "{:?} at {seen:?}", text.galley.text());
        }
    }
    // The whole path shows for the row that is cut, and not for the one that isn't.
    for (remove, path, shown) in [(removes[0], long.as_str(), true), (removes[1], "/nowhere/short.rgis", false)] {
        h.hover_at(remove.left_center() - egui::vec2(20.0, 0.0));
        h.run_steps(8);
        assert_eq!(h.query_by_label(path).is_some(), shown, "{path}");
    }
}

#[test]
fn a_one_letter_folder_with_no_room_left_shows_the_path_too() {
    let listing = |path: &str| {
        let store = Store::default();
        store.lock().unwrap().insert("recent_projects".into(), path.into());
        start_page(RustGisApp::with_sample().with_services(services(&store)))
    };
    // A name that fits its row and leaves the folder, "/", less than its own width.
    let h = listing("/a.rgis");
    let (row, gap) = (h.get_by_role_and_label(Role::Button, "a.rgis").rect(), h.ctx.global_style().spacing.item_spacing.x);
    let width = |name: &str| {
        let font = rustgis_ui_egui::theme::semibold(13.0);
        h.ctx.fonts_mut(|f| f.layout_no_wrap(name.into(), font, egui::Color32::BLACK).size().x)
    };
    let name =
        (1..2000).map(|n| format!("{}.rgis", "i".repeat(n))).take_while(|name| width(name) <= row.width() - gap - 1.0).last().unwrap();
    let path = format!("/{name}");
    let mut h = listing(&path);
    let clipped = h.output().shapes.iter().any(|s| {
        matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "/" && !t.galley.elided && t.visual_bounding_rect().right() > s.clip_rect.right())
    });
    assert!(clipped, "the folder is past the end of its row");
    h.hover_at(h.get_by_role_and_label(Role::Button, &name).rect().center());
    h.run_steps(8);
    assert!(h.query_by_label(&path).is_some());
}

#[test]
fn rows_leave_no_gap_between_them_and_keep_clear_of_remove() {
    let dir = Folder::new("gap");
    let h = two_projects(&dir, &Store::default());
    let row = |name: &str| h.get_by_role_and_label(Role::Button, name).rect();
    assert!((row("b.rgis").bottom() - row("a.rgis").top()).abs() < 0.5, "{:?} {:?}", row("b.rgis"), row("a.rgis"));
    assert!(row("b.rgis").right() <= row("Remove b.rgis from Recent Projects").left());
}

/// Draws with a custom theme's sizes: Light's, changed by `set`.
fn resize(h: &mut Harness, set: impl FnOnce(&mut rustgis_ui_egui::theme::Metrics)) {
    let mut sizes = rustgis_ui_egui::theme::Metrics::standard();
    set(&mut sizes);
    rustgis_ui_egui::theme::apply(&h.ctx, &rustgis_ui_egui::theme::Tokens::get(&h.ctx), &sizes);
    h.run_steps(2);
}

#[test]
fn rows_are_as_tall_as_their_text_in_a_custom_theme() {
    let dir = Folder::new("tall");
    let mut h = two_projects(&dir, &Store::default());
    let folder = dir.0.display().to_string();
    for (body, rest) in [(36.0, None), (6.0, Some(8.0))] {
        resize(&mut h, |m| {
            m.body = body;
            if let Some(row) = rest {
                (m.row_height, m.button_text, m.button_padding, m.item_spacing) = (row, 6.0, [0.0; 2], [0.0; 2]);
            }
        });
        let mut seen = 0;
        for s in &h.output().shapes {
            let egui::Shape::Text(text) = &s.shape else { continue };
            if ["a.rgis", "b.rgis", folder.as_str()].contains(&text.galley.text()) {
                let (drawn, clip) = (text.visual_bounding_rect(), s.clip_rect);
                assert!(clip.top() <= drawn.top() && drawn.bottom() <= clip.bottom(), "{:?}: {drawn:?} in {clip:?}", text.galley.text());
                seen += 1;
            }
        }
        assert_eq!(seen, 4, "two names and their folders, body {body}");
    }
}

#[test]
fn a_row_reaches_remove_in_a_theme_with_wide_spacing() {
    let dir = Folder::new("wide");
    let mut h = two_projects(&dir, &Store::default());
    resize(&mut h, |m| m.item_spacing[0] = 40.0);
    let at = far_from_the_name(&h);
    h.hover_at(at);
    h.run_steps(2);
    assert_eq!(highlights(&h).len(), 1);
    h.drag_at(at);
    h.drop_at(at);
    h.run_steps(2);
    assert_eq!(h.state().session.path, Some(PathBuf::from(dir.file("b.rgis"))));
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
