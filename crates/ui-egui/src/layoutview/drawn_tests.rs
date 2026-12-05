//! The Layout view's page drawing and what is said of it (#3253).

use crate::RustGisApp;
use egui::vec2;
use rustgis_engine::data::{Coord, Dataset, Geometry, GeometryType};
use serde_json::json;

/// A directory of the test's own, removed with it.
struct Dir(std::path::PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn view(app: RustGisApp) -> egui_kittest::Harness<'static, RustGisApp> {
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            super::show(app, ui);
        },
        app,
    );
    h.run_steps(3);
    h
}

fn failures(h: &egui_kittest::Harness<'static, RustGisApp>) -> Vec<String> {
    h.state().session.notices.iter().filter(|n| n.text.contains("couldn't be drawn")).map(|n| n.text.clone()).collect()
}

/// A layer read in place from a file of the test's own, and the app with a blank layout "Fails"
/// open on a map frame.
fn framing_a_streamed_layer() -> (Dir, std::path::PathBuf, RustGisApp) {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-page-fails-{}-{nanos}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let shp = dir.0.join("sites.shp");
    let mut ds = Dataset::new("sites", GeometryType::Point, vec![]);
    ds.push(Some(Geometry::Point(Coord::new(5.0, 5.0))), vec![]);
    rustgis_engine::data::io::write_path(&ds, &shp).unwrap();
    let mut app = RustGisApp::with_sample();
    app.run("layer.addData", json!({"path": shp.display().to_string(), "stream": true})).unwrap();
    app.run("layout.new", json!({"name": "Fails", "template": "blank"})).unwrap();
    app.run("layout.addFrame", json!({})).unwrap();
    (dir, shp, app)
}

/// Removes the layer's file and adds a legend that counts: it reads its layers whole, which the
/// file now refuses, so the page can't be drawn.
fn break_the_page(h: &mut egui_kittest::Harness<'static, RustGisApp>, shp: &std::path::Path) {
    std::fs::remove_file(shp).unwrap();
    h.state_mut().run("layout.addElement", json!({"kind": "legend", "showCounts": true})).unwrap();
    h.run_steps(5);
}

/// A page that can't be drawn keeps the picture drawn before, says why once, and isn't drawn
/// again until it changes or something lands.
#[test]
fn a_page_that_cannot_be_drawn_says_so_once_and_keeps_the_picture_before() {
    let (_dir, shp, app) = framing_a_streamed_layer();
    let mut h = view(app);
    assert!(h.state().layout.texture.is_some(), "the page is drawn while the file is there");
    assert!(failures(&h).is_empty(), "{:?}", failures(&h));

    break_the_page(&mut h, &shp);
    assert_eq!(failures(&h).len(), 1, "{:?}", h.state().session.notices.iter().map(|n| &n.text).collect::<Vec<_>>());
    assert!(h.state().layout.texture.is_some(), "the picture drawn before stays");
    assert!(h.state().layout.key.is_some_and(|k| k.0 == h.state().session.revision), "not tried again on every frame");
    assert_eq!(super::tests::busy_marks(&h), 0, "a page that failed isn't still loading");
    h.run_steps(30);
    let delay = h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    // The page waits on a timer: nothing else may wake the interface when something lands, and
    // without one a failed page could wait for a repaint that never comes.
    assert!(delay <= std::time::Duration::from_millis(250), "a timer while it waits: {delay:?}");

    h.state_mut().layout.redraw();
    h.run_steps(3);
    assert_eq!(failures(&h).len(), 1, "the same failure is said once: {:?}", failures(&h));

    // The texts are looked at whether or not the page could be drawn.
    let long = "a text far too long for its box ".repeat(20);
    let added = h.state_mut().run("layout.addElement", json!({"kind": "text", "text": long, "x": 10, "y": 10, "w": 30, "h": 8}));
    let id = added.unwrap()["element"].as_u64().unwrap();
    h.run_steps(5);
    let losses = h.state().layout.text_losses.clone().expect("the Format pane is told").1;
    assert!(losses.iter().any(|l| u64::from(l.id) == id), "{losses:?}");
}

/// Another layout that can't be drawn doesn't show the picture of the one open before it.
#[test]
fn a_layout_that_cannot_be_drawn_does_not_show_anothers_picture() {
    let (_dir, shp, mut app) = framing_a_streamed_layer();
    app.run("layout.new", json!({"name": "Other", "template": "blank"})).unwrap();
    let mut h = view(app);
    assert!(h.state().layout.texture.is_some());
    h.state_mut().run("layout.activate", json!({"name": "Fails"})).unwrap();
    break_the_page(&mut h, &shp);
    h.state_mut().run("layout.activate", json!({"name": "Other"})).unwrap();
    h.run_steps(3);
    assert!(h.state().layout.texture.is_some(), "a page that can be drawn is shown");
    h.state_mut().run("layout.activate", json!({"name": "Fails"})).unwrap();
    h.run_steps(3);
    assert!(h.state().layout.texture.is_none(), "not the other layout's picture");
}

/// A page refused only because a tile archive was reloaded under it is no failure to report: it
/// is drawn again.
#[test]
fn a_page_drawn_under_an_archive_reload_says_nothing_and_is_tried_again() {
    let mut app = RustGisApp::with_sample();
    let ctx = egui::Context::default();
    let key = (app.session.revision, 0, [100, 100], 960, 297, 210);
    let failed = rustgis_engine::cmd::layout::ViewFailed {
        error: rustgis_engine::render::ARCHIVE_CHANGED.to_string(),
        text_losses: Vec::new(),
        text_note: None,
    };
    let landed = super::landings();
    super::page_failed(&mut app, &ctx, "Fails", key, landed, std::time::Duration::from_secs(1), failed);
    assert!(app.session.notices.iter().all(|n| !n.text.contains("couldn't be drawn")));
    assert_eq!(app.layout.key, Some(key), "not drawn again on every frame");
    let wait = app.layout.page_wait.expect("drawn again later");
    let wait = super::PageWait { drawn: Some(10.0), ..wait };
    assert!(!super::redraw_due(wait, landed, 11.0, || false), "its pause is four times what the drawing took");
    assert!(super::redraw_due(wait, landed, 14.0, || false), "and then it is drawn again, whether or not anything landed");
}

/// The picture kept for a page that can't be drawn goes with its layout, not with its name.
#[test]
fn the_picture_kept_goes_with_its_layout_not_its_name() {
    let (_dir, shp, app) = framing_a_streamed_layer();
    let mut h = view(app);
    break_the_page(&mut h, &shp);
    assert!(h.state().layout.texture.is_some());
    h.state_mut().run("layout.rename", json!({"name": "Fails", "newName": "Renamed"})).unwrap();
    h.run_steps(3);
    assert!(h.state().layout.texture.is_some(), "a renamed layout keeps its picture");

    h.state_mut().run("layout.new", json!({"name": "Other", "template": "blank"})).unwrap();
    h.run_steps(3);
    assert!(h.state().layout.texture.is_some());
    // The name of the layout shown passes to the one that can't be drawn, between two frames.
    h.state_mut().run("layout.rename", json!({"name": "Other", "newName": "Gone"})).unwrap();
    h.state_mut().run("layout.rename", json!({"name": "Renamed", "newName": "Other"})).unwrap();
    h.state_mut().run("layout.activate", json!({"name": "Other"})).unwrap();
    h.run_steps(3);
    assert!(h.state().layout.texture.is_none(), "not the picture of the layout that had its name");
}

/// What was said of a layout that couldn't be drawn goes with it too: another that takes its name
/// and fails alike is said, and a renamed one isn't said again.
#[test]
fn a_failure_said_goes_with_its_layout_not_its_name() {
    let (_dir, shp, mut app) = framing_a_streamed_layer();
    app.run("layout.new", json!({"name": "Second", "template": "blank"})).unwrap();
    app.run("layout.addFrame", json!({})).unwrap();
    app.run("layout.addElement", json!({"kind": "legend", "showCounts": true})).unwrap();
    app.run("layout.activate", json!({"name": "Fails"})).unwrap();
    let mut h = view(app);
    break_the_page(&mut h, &shp);
    assert_eq!(failures(&h).len(), 1, "{:?}", failures(&h));
    h.state_mut().run("layout.rename", json!({"name": "Fails", "newName": "Gone"})).unwrap();
    h.run_steps(5);
    assert_eq!(failures(&h).len(), 1, "a renamed layout isn't said again: {:?}", failures(&h));
    h.state_mut().run("layout.rename", json!({"name": "Second", "newName": "Fails"})).unwrap();
    h.state_mut().run("layout.activate", json!({"name": "Fails"})).unwrap();
    h.run_steps(5);
    assert_eq!(failures(&h).len(), 2, "the layout that took its name is: {:?}", failures(&h));
}
