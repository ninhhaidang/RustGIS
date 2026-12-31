//! The page drawn on its own thread (#3253).

use crate::RustGisApp;
use egui::vec2;
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

type View = egui_kittest::Harness<'static, RustGisApp>;

/// An app on the desktop's reads, with a blank layout "Page" open on a map frame.
fn app() -> RustGisApp {
    let mut app = RustGisApp::with_sample();
    app.reads_off_frame = true;
    app.run("layout.new", json!({"name": "Page", "template": "blank"})).unwrap();
    app.run("layout.addFrame", json!({})).unwrap();
    app
}

/// The view after the frame that asks for its page: a drawing lands only in a later frame.
fn view(app: RustGisApp) -> View {
    let mut fonts = false;
    egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).with_max_steps(1).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            super::super::show(app, ui);
        },
        app,
    )
}

/// Runs frames until no page is being drawn.
fn settle(h: &mut View) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    h.step();
    while h.state().page_drawing() {
        assert!(std::time::Instant::now() < end, "the page never landed");
        std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the page's thread publishes to a channel the frame polls
        h.step();
    }
}

fn said(h: &View, part: &str) -> usize {
    h.state().session.notices.iter().filter(|n| n.text.contains(part)).count()
}

fn current(h: &View) -> bool {
    h.state().layout.key.is_some_and(|k| k.0 == h.state().session.revision)
}

#[test]
fn the_first_page_is_drawn_on_the_thread_and_then_shown() {
    let mut h = view(app());
    h.step();
    assert!(h.state().page_drawing());
    assert!(h.state().layout.texture.is_none(), "nothing to show yet");
    assert_eq!(super::super::tests::busy_marks(&h), 1);
    settle(&mut h);
    assert!(h.state().layout.texture.is_some());
    assert!(current(&h));
    assert_eq!(super::super::tests::busy_marks(&h), 0);
}

/// A frame that follows a map theme (#4887) is drawn on the thread from a copy of its map, kept
/// for the next drawing with the page's: the project's own maps get none.
#[test]
fn a_themed_frame_s_map_is_copied_on_the_thread_and_kept() {
    let mut app = app();
    app.run("map.theme.add", json!({"name": "Dry"})).unwrap();
    app.run("layout.update", json!({"element": 1, "theme": "Dry"})).unwrap();
    let mut h = view(app);
    for _ in 0..2 {
        settle(&mut h);
        assert!(current(&h));
        let kept = h.state_mut().layout.worker.copy.as_mut().map(|copy| copy.maps_mut().len());
        let own = h.state().session.project.maps.len();
        assert_eq!((kept, own), (Some(2), 1));
        h.state_mut().layout.zoom = 2.0;
    }
}

#[test]
fn an_edit_during_a_drawing_is_drawn_after_it() {
    let mut h = view(app());
    h.step();
    assert!(h.state().page_drawing(), "edited while the first one is drawn");
    h.state_mut().run("layout.addElement", json!({"kind": "rectangle"})).unwrap();
    settle(&mut h);
    assert!(h.state().layout.texture.is_some());
    assert!(current(&h), "the page as edited");
}

#[test]
fn a_redraw_asked_during_a_drawing_is_not_lost() {
    let mut h = view(app());
    h.step();
    h.state_mut().layout.redraw();
    let first = |h: &View| h.state().layout.worker.flight.as_ref().map(|f| f.started);
    let started = first(&h);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while h.state().layout.texture.is_none() {
        assert!(std::time::Instant::now() < end, "the page never landed");
        std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the page's thread publishes to a channel the frame polls
        h.step();
    }
    assert!(h.state().page_drawing() && first(&h) != started, "a second drawing started");
}

#[test]
fn a_layout_removed_during_a_drawing_shows_nothing_of_it() {
    let mut h = view(app());
    h.step();
    h.state_mut().run("project.new", json!({})).unwrap();
    let ctx = h.ctx.clone();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while h.state().page_drawing() {
        assert!(std::time::Instant::now() < end, "the page never landed");
        std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the page's thread publishes to a channel the frame polls
        super::release(h.state_mut(), &ctx);
    }
    assert!(h.state().layout.texture.is_none());
    assert!(h.state().layout.worker.copy.is_none(), "the maps' copy is let go");
}

#[test]
fn leaving_the_layout_lets_the_copy_go() {
    let mut h = view(app());
    settle(&mut h);
    assert!(h.state().layout.worker.copy.is_some(), "kept for a zoom or a resize");
    h.state_mut().session.active_layout = None;
    let ctx = h.ctx.clone();
    super::release(h.state_mut(), &ctx);
    assert!(h.state().layout.worker.copy.is_none());
}

#[test]
fn a_bug_in_drawing_is_said_once_and_the_thread_goes_on() {
    let mut app = app();
    app.layout.worker.panic = true;
    let mut h = view(app);
    settle(&mut h);
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(said(&h, "failed unexpectedly"), 1);
    assert!(!h.state().page_drawing());
    assert_eq!(super::super::tests::busy_marks(&h), 0);
    h.state_mut().layout.worker.panic = false;
    h.state_mut().run("layout.addElement", json!({"kind": "rectangle"})).unwrap();
    settle(&mut h);
    assert!(h.state().layout.texture.is_some());
}

#[test]
fn a_thread_refused_is_said_once_and_the_page_drawn_anyway() {
    let mut app = app();
    app.layout.worker.refuse = true;
    let mut h = view(app);
    h.step();
    assert!(!h.state().page_drawing());
    assert!(h.state().layout.texture.is_some(), "drawn on the interface's thread");
    h.state_mut().layout.redraw();
    h.step();
    assert_eq!(said(&h, "no thread could be started"), 1);
}

/// A time step or a raster landing moves no revision: the copy made before would draw without it.
#[test]
fn a_redraw_draws_on_a_new_copy() {
    let mut h = view(app());
    settle(&mut h);
    assert!(h.state().layout.worker.copy.is_some());
    h.state_mut().layout.redraw();
    assert!(h.state().layout.worker.copy.is_none());
}

#[test]
fn a_copy_of_an_earlier_revision_is_not_kept() {
    let mut h = view(app());
    h.step();
    h.state_mut().session.active_layout = None;
    h.state_mut().run("layout.addElement", json!({"layout": "Page", "kind": "rectangle"})).unwrap();
    h.state_mut().session.active_layout = None;
    let ctx = h.ctx.clone();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while h.state().page_drawing() {
        assert!(std::time::Instant::now() < end, "the page never landed");
        std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the page's thread publishes to a channel the frame polls
        super::land(h.state_mut(), &ctx, None);
    }
    assert!(h.state().layout.worker.copy.is_none());
}

#[test]
fn a_thread_that_ends_without_answering_is_said() {
    let mut h = view(app());
    h.step();
    h.state_mut().layout.worker.flight.as_mut().expect("drawing").done = std::sync::mpsc::channel().1;
    h.step();
    assert_eq!(said(&h, "ended unexpectedly"), 1);
    assert!(!h.state().page_drawing());
}

/// A copy kept with a layer read in place would hold its rows twice for as long as the layout is
/// shown.
#[test]
fn a_copy_that_read_a_layer_in_place_is_not_kept() {
    let (_dir, _shp, mut app) = super::super::drawn_tests::framing_a_streamed_layer();
    app.reads_off_frame = true;
    let mut h = view(app);
    settle(&mut h);
    assert!(h.state().layout.texture.is_some());
    assert!(h.state().layout.worker.copy.is_none());
}

#[test]
fn leaving_the_layout_lets_the_pictures_go_whether_or_not_a_copy_is_kept() {
    let (_dir, _shp, mut app) = super::super::drawn_tests::framing_a_streamed_layer();
    app.reads_off_frame = true;
    let mut h = view(app);
    settle(&mut h);
    assert!(h.state().layout.worker.copy.is_none(), "a copy that read a layer in place isn't kept");
    assert!(h.state().layout.worker.pictures_held);
    h.state_mut().session.active_layout = None;
    let ctx = h.ctx.clone();
    super::release(h.state_mut(), &ctx);
    assert!(!h.state().layout.worker.pictures_held);
}

#[test]
fn a_thread_that_ends_while_no_page_is_shown_is_said_too() {
    let mut h = view(app());
    h.step();
    h.state_mut().layout.worker.flight.as_mut().expect("drawing").done = std::sync::mpsc::channel().1;
    let ctx = h.ctx.clone();
    super::land(h.state_mut(), &ctx, None);
    assert_eq!(said(&h, "ended unexpectedly"), 1);
    assert!(!h.state().page_drawing());
}

#[test]
fn the_systems_a_page_drawn_on_the_thread_used_reach_the_session() {
    let mut app = app();
    app.run("map.projection", json!({"type": "EPSG:2056"})).unwrap();
    // What the command and the frames so far noted on this thread isn't the drawing's.
    let _ = rustgis_engine::data::raster::crs::take_used();
    app.session.crs_used_elsewhere.clear();
    let mut h = view(app);
    settle(&mut h);
    assert!(
        h.state().session.crs_used_elsewhere.iter().any(|(_, label)| label.contains("2056")),
        "{:?}",
        h.state().session.crs_used_elsewhere
    );
}

#[test]
fn a_bug_that_happens_again_is_the_same_failure_whatever_its_incident() {
    use super::super::without_incident;
    use rustgis_engine::data::incident::{caught, message};
    // Two incidents kept, as two bugs drawing the page leave.
    let first_bug: Box<dyn std::any::Any + Send> = Box::new("a first bug in drawing the page");
    let second_bug: Box<dyn std::any::Any + Send> = Box::new("a second bug in drawing the page");
    let (a, b) = (caught(first_bug.as_ref()).id, caught(second_bug.as_ref()).id);
    let (first, again) = (message("Layout view", false, &a), message("Layout view", false, &b));
    assert_ne!(first, again);
    assert_eq!(without_incident(&first), without_incident(&again));
    assert_ne!(without_incident(&first), without_incident("another failure"));
    // The words around the reference may be translated: it goes by the reference alone.
    let said = |id: &str| format!("La vue de mise en page a échoué (incident n° {id}). Détails dans Messages");
    assert_eq!(without_incident(&said(&a)), without_incident(&said(&b)));
    // Other words that look like a reference, of no incident kept, are two failures.
    let size = |n: &str| format!("A picture of 1000 by {n} pixels (ABCDEF) is too large");
    assert_ne!(without_incident(&size("123456")), without_incident(&size("654321")));
    assert_eq!(without_incident(&size("123456")), size("123456"));
}

#[test]
fn a_bug_drawing_the_page_is_said_in_the_interface_language() {
    let payload: Box<dyn std::any::Any + Send> = Box::new("a bug in drawing");
    let said = crate::bug_raw(crate::tl_raw!("Layout view"), payload.as_ref());
    assert!(said.starts_with("Layout view failed unexpectedly, a bug in RustGIS (incident "), "{said}");
    // The page's thread says it in the language the interface had when the drawing started.
    let fr = crate::i18n::Lang::from_code("fr").unwrap();
    crate::i18n::set_current(fr);
    let mut app = app();
    app.layout.worker.panic = true;
    let mut h = view(app);
    settle(&mut h);
    crate::i18n::set_current(crate::i18n::Lang::EN);
    let notice = h.state().session.notices.iter().find(|n| n.text.contains("(incident ")).map(|n| n.text.clone());
    let incident = notice.as_deref().and_then(rustgis_engine::data::incident::named);
    assert!(incident.is_some_and(|i| i.message.ends_with("said in fr")), "{notice:?}");
}

#[test]
fn low_memory_lets_go_the_copy_and_clears_the_drawing_under_way_where_it_lands() {
    let mut h = view(app());
    settle(&mut h);
    assert!(h.state().layout.worker.copy.is_some(), "kept after a drawing");
    assert!(h.state().layout.worker.pictures_held, "the thread has drawn");
    h.state_mut().layout.release_memory();
    assert!(h.state().layout.worker.copy.is_none());
    assert!(!h.state().layout.worker.pictures_held, "its decoded pictures are let go too");
    h.state_mut().layout.redraw();
    h.step();
    assert!(h.state().page_drawing());
    h.state_mut().layout.release_memory();
    assert!(h.state().layout.worker.flight.as_ref().is_some_and(|f| f.trimmed));
    settle(&mut h);
    assert!(h.state().layout.worker.copy.is_none(), "what it returned isn't kept");
}

#[test]
fn a_drawing_that_ends_behind_project_backstage_is_taken() {
    let mut h = view(app());
    h.step();
    assert!(h.state().page_drawing());
    h.state_mut().ui.backstage = true;
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while h.state().page_drawing() {
        assert!(std::time::Instant::now() < end, "left unread");
        std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the page's thread publishes to a channel the frame polls
        let ctx = h.ctx.clone();
        super::release(h.state_mut(), &ctx);
    }
}

/// A view that opens Project backstage as soon as its page is being drawn, as a frame does (the
/// page isn't shown then, and `release` is what takes its drawing).
fn view_hidden_once(app: RustGisApp) -> View {
    let mut fonts = false;
    egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).with_max_steps(1).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
            } else if app.ui.backstage {
                super::release(app, &ui.ctx().clone());
            } else {
                super::super::show(app, ui);
                app.ui.backstage = app.page_drawing();
            }
        },
        app,
    )
}

#[test]
fn a_bug_in_a_drawing_that_ends_behind_project_backstage_is_said() {
    let mut app = app();
    app.layout.worker.panic = true;
    let mut h = view_hidden_once(app);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    h.step();
    assert!(h.state().ui.backstage, "its drawing began");
    while h.state().page_drawing() {
        assert!(std::time::Instant::now() < end, "left unread");
        std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the page's thread publishes to a channel the frame polls
        h.step();
    }
    assert_eq!(said(&h, "failed unexpectedly"), 1);
    assert!(h.state().layout.page_error.is_none(), "page_error is of the page shown: another layout's same failure is said too");
}

/// A view whose page is edited in the frame that starts its drawing, so the drawing is of an
/// earlier revision whenever it ends.
fn view_edited_once(app: RustGisApp, still_failing: bool) -> View {
    let (mut fonts, mut edited) = (false, false);
    egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).with_max_steps(1).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            super::super::show(app, ui);
            if app.page_drawing() && !edited {
                edited = true;
                app.layout.worker.panic = still_failing;
                app.run("layout.addElement", json!({"kind": "rectangle"})).unwrap();
            }
        },
        app,
    )
}

#[test]
fn a_bug_in_a_drawing_the_page_edited_since_is_said() {
    let mut app = app();
    app.layout.worker.panic = true;
    let mut h = view_edited_once(app, false);
    settle(&mut h);
    assert_eq!(said(&h, "failed unexpectedly"), 1);
    assert!(h.state().layout.texture.is_some(), "the edited page is drawn after it");
}

#[test]
fn the_same_bug_in_a_drawing_and_the_one_after_it_is_said_once() {
    let mut app = app();
    app.layout.worker.panic = true;
    let mut h = view_edited_once(app, true);
    settle(&mut h);
    assert_eq!(said(&h, "failed unexpectedly"), 1);
}

#[test]
fn an_archive_changed_under_a_page_that_isnt_shown_is_not_a_failure() {
    let mut a = app();
    super::say_not_drawn(&mut a, (1, "Page"), rustgis_engine::render::ARCHIVE_CHANGED);
    assert_eq!(a.session.notices.iter().filter(|n| n.text.contains("couldn't be drawn")).count(), 0);
    super::say_not_drawn(&mut a, (1, "Page"), "another failure");
    assert_eq!(a.session.notices.iter().filter(|n| n.text.contains("couldn't be drawn")).count(), 1);
}

#[test]
fn a_failure_is_told_by_the_layout_it_is_of_not_the_name_it_had() {
    let mut a = app();
    let (id, other) = (a.session.project.layouts[0].instance_id(), u64::MAX);
    a.run("layout.rename", json!({"name": "Page", "newName": "Renamed"})).unwrap();
    // Its drawing started under the old name: said under the name it has now, and once.
    super::say_not_drawn(&mut a, (id, "Page"), "a bug");
    super::say_not_drawn(&mut a, (id, "Page"), "a bug");
    // Another layout that fails alike isn't hidden by it.
    super::say_not_drawn(&mut a, (other, "Other"), "a bug");
    let said: Vec<_> = a.session.notices.iter().filter(|n| n.text.contains("couldn't be drawn")).map(|n| n.text.clone()).collect();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].contains("'Renamed'"), "{said:?}");
}

/// A view whose project is replaced in the frame that starts its drawing.
fn view_replaced_once(app: RustGisApp) -> View {
    let (mut fonts, mut replaced) = (false, false);
    egui_kittest::Harness::builder().with_size(vec2(1000.0, 760.0)).with_max_steps(1).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            super::super::show(app, ui);
            if app.page_drawing() && !replaced {
                replaced = true;
                app.layout.worker.panic = false;
                app.session.opened += 1;
            }
        },
        app,
    )
}

#[test]
fn a_bug_in_a_drawing_of_a_project_since_replaced_is_said() {
    let mut app = app();
    app.layout.worker.panic = true;
    let mut h = view_replaced_once(app);
    settle(&mut h);
    assert_eq!(said(&h, "failed unexpectedly"), 1);
}

#[test]
fn a_hidden_layer_read_in_place_lets_the_copy_be_kept() {
    let (_dir, _shp, mut app) = super::super::drawn_tests::framing_a_streamed_layer();
    app.reads_off_frame = true;
    app.run("layer.visibility", json!({"visible": false})).unwrap();
    let streamed: Vec<_> = app.session.map().layers.iter().filter(|l| l.source.is_some()).map(|l| l.visible).collect();
    assert_eq!(streamed, [false], "the streamed layer is hidden");
    let mut h = view(app);
    settle(&mut h);
    assert!(h.state().layout.worker.copy.is_some(), "nothing was read in place");
}

// A drawing out of date is stopped (#3253).

/// The view after the frame that starts the first drawing, which waits until `release` is sent,
/// and whether it found itself stopped once let go.
fn view_held(mut app: RustGisApp) -> (View, mpsc::Sender<()>, Arc<AtomicBool>) {
    let (release, hold) = mpsc::channel();
    let seen = Arc::new(AtomicBool::new(false));
    app.layout.worker.hold = Some((hold, seen.clone()));
    let mut h = view(app);
    h.step();
    assert!(h.state().page_drawing());
    (h, release, seen)
}

fn started(h: &View) -> Option<web_time::Instant> {
    h.state().layout.worker.flight.as_ref().map(|f| f.started)
}

/// Runs frames until the drawing under way is another one than `first`, or none.
fn until_not(h: &mut View, first: Option<web_time::Instant>) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while started(h) == first {
        assert!(std::time::Instant::now() < end, "the stopped drawing never ended");
        std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the page's thread publishes to a channel the frame polls
        h.step();
    }
}

#[test]
fn a_drawing_the_page_was_zoomed_under_is_stopped_and_nothing_of_it_is_shown() {
    let mut h = view(app());
    settle(&mut h);
    let before = h.state().layout.texture.as_ref().map(|t| t.id());
    assert!(before.is_some(), "a page to keep");
    let (release, hold) = mpsc::channel();
    let seen = Arc::new(AtomicBool::new(false));
    h.state_mut().layout.worker.hold = Some((hold, seen.clone()));
    h.state_mut().layout.zoom = 2.0;
    h.step();
    assert!(h.state().page_drawing());
    let first = started(&h);
    h.state_mut().layout.zoom = 4.0;
    h.step();
    assert_eq!(started(&h), first, "no second drawing starts beside it");
    release.send(()).unwrap();
    until_not(&mut h, first);
    assert!(seen.load(Ordering::Relaxed), "the drawing was stopped");
    assert_eq!(h.state().layout.texture.as_ref().map(|t| t.id()), before, "the stopped drawing's page is not shown: the one before stays");
    settle(&mut h);
    assert!(current(&h) && h.state().layout.texture.is_some(), "the new one lands");
    assert_eq!(said(&h, "couldn't be drawn"), 0);
}

#[test]
fn a_drawing_of_a_layout_switched_away_from_is_stopped() {
    let (mut h, release, seen) = view_held(app());
    let first = started(&h);
    h.state_mut().run("layout.new", json!({"name": "Other", "template": "blank"})).unwrap();
    h.step();
    assert_eq!(started(&h), first, "no second drawing starts beside it");
    release.send(()).unwrap();
    until_not(&mut h, first);
    assert!(seen.load(Ordering::Relaxed), "the drawing was stopped");
    settle(&mut h);
    assert!(current(&h) && h.state().layout.texture.is_some());
    assert_eq!(said(&h, "couldn't be drawn"), 0);
}

#[test]
fn a_series_index_that_is_blocked_during_a_drawing_stops_it_and_clears_the_page() {
    let mut app = RustGisApp::with_sample();
    app.reads_off_frame = true;
    app.run("layout.new", json!({"name": "Series", "template": "map"})).unwrap();
    app.run("layout.series", json!({"layer": "Countries"})).unwrap();
    let (mut h, release, seen) = view_held(app);
    let first = started(&h);
    h.state_mut().session.map_mut().layers.iter_mut().find(|l| l.name == "Countries").unwrap().dataset.windowed = true;
    h.step();
    release.send(()).unwrap();
    until_not(&mut h, first);
    assert!(seen.load(Ordering::Relaxed), "the drawing was stopped");
    assert!(h.state().layout.texture.is_none() && !h.state().page_drawing(), "no page, and none drawn");
}

#[test]
fn a_bug_in_a_stopped_drawing_is_still_said() {
    let mut app = app();
    app.layout.worker.panic = true;
    let (mut h, release, seen) = view_held(app);
    let first = started(&h);
    // The drawing under way carries its own `panic`; this is for the one after it.
    h.state_mut().layout.worker.panic = false;
    h.state_mut().layout.zoom = 2.0;
    h.step();
    release.send(()).unwrap();
    until_not(&mut h, first);
    settle(&mut h);
    assert!(seen.load(Ordering::Relaxed), "the drawing was stopped");
    assert_eq!(said(&h, "failed unexpectedly"), 1);
    assert!(current(&h));
}

#[test]
fn leaving_the_layout_stops_the_drawing_under_way() {
    let (mut h, release, seen) = view_held(app());
    let first = started(&h);
    h.state_mut().session.active_layout = None;
    let ctx = h.ctx.clone();
    super::release(h.state_mut(), &ctx);
    release.send(()).unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while started(&h) == first {
        assert!(std::time::Instant::now() < end, "the stopped drawing never ended");
        std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the page's thread publishes to a channel the frame polls
        super::release(h.state_mut(), &ctx);
    }
    assert!(seen.load(Ordering::Relaxed), "the drawing was stopped");
}

#[test]
fn a_revision_that_moves_alone_does_not_stop_the_drawing() {
    // A time step or an edit every so often must not leave a slow page undrawn.
    let (mut h, release, seen) = view_held(app());
    let first = started(&h);
    h.state_mut().run("layout.addElement", json!({"kind": "rectangle"})).unwrap();
    h.step();
    release.send(()).unwrap();
    until_not(&mut h, first);
    assert!(!seen.load(Ordering::Relaxed), "the drawing was not stopped");
    settle(&mut h);
    assert!(current(&h) && h.state().layout.texture.is_some());
}

/// A page that failed to draw lands on a page already shown, as a drawing whose flight flag is
/// `flagged` and whose thread read `stopped` after drawing.
fn landed_failure(flagged: bool, stopped: bool, crs_used: Vec<(String, String)>) -> View {
    let mut h = view(app());
    settle(&mut h);
    let li = h.state().session.active_layout.unwrap();
    let id = h.state().session.project.layouts[li].instance_id();
    let (tx, done) = mpsc::channel();
    let flight = super::Flight {
        key: h.state().layout.key.unwrap(),
        pictured: id,
        opened: h.state().session.opened,
        name: "Page".into(),
        landed: (0, 0),
        started: web_time::Instant::now(),
        stop: Arc::new(AtomicBool::new(flagged)),
        again: false,
        trimmed: false,
        checks: Vec::new(),
        done,
    };
    h.state_mut().layout.worker.flight = Some(flight);
    let failed = rustgis_engine::cmd::layout::ViewFailed { error: "a failure".into(), text_losses: Vec::new(), text_note: None };
    let copy = Some(h.state().session.page_maps());
    tx.send(super::Done { drawn: Err(failed), said: None, copy, crs_used, stopped }).unwrap();
    let ctx = h.ctx.clone();
    super::land(h.state_mut(), &ctx, Some(id));
    h
}

#[test]
fn a_drawing_stopped_after_it_ended_is_discarded() {
    // The thread read its flag clear and replied; the frame stopped it before taking the reply.
    let h = landed_failure(true, false, Vec::new());
    assert!(h.state().layout.page_error.is_none(), "nothing of a stopped drawing is shown");
    assert_eq!(said(&h, "couldn't be drawn"), 0);
}

#[test]
fn a_drawing_the_thread_found_stopped_is_discarded() {
    let h = landed_failure(false, true, Vec::new());
    assert!(h.state().layout.page_error.is_none(), "nothing of a stopped drawing is shown");
    assert_eq!(said(&h, "couldn't be drawn"), 0);
}

#[test]
fn a_drawing_not_stopped_lands_its_failure() {
    let h = landed_failure(false, false, Vec::new());
    assert!(h.state().layout.page_error.is_some());
    assert_eq!(said(&h, "couldn't be drawn"), 1);
}

#[test]
fn the_systems_a_stopped_drawing_asked_for_are_still_noted() {
    // Its transformers may be kept, so the next drawing needn't ask for them again.
    let used = vec![("+proj=merc".to_string(), "EPSG:3857".to_string())];
    let h = landed_failure(true, true, used.clone());
    assert!(h.state().session.crs_used_elsewhere.contains(&used[0]));
}

/// The page drawn, then a pan of its first frame begun on the thread: the view and the frame's id.
fn view_panning() -> (View, u32) {
    let mut h = view(app());
    settle(&mut h);
    let li = h.state().session.active_layout.unwrap();
    let id = h.state().session.project.layouts[li].first_frame().unwrap();
    h.state_mut().layout.drag = Some(super::super::Drag::PanFrame(id, (0.0, 0.0)));
    (h, id)
}

/// Runs frames until the pan's map is no longer being drawn.
fn settle_pan(h: &mut View) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    h.step();
    while h.state().layout.worker.pan.is_some() {
        assert!(std::time::Instant::now() < end, "the pan's map never landed");
        std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the page's thread publishes to a channel the frame polls
        h.step();
    }
}

#[test]
fn a_pan_starts_at_once_and_its_map_comes_from_the_thread() {
    let (mut h, id) = view_panning();
    let (release, hold) = mpsc::channel();
    h.state_mut().layout.worker.hold = Some((hold, Arc::new(AtomicBool::new(false))));
    h.step();
    let (pid, map) = h.state().layout.pan_preview.as_ref().expect("the pan began");
    assert!(*pid == id && map.is_none(), "the page slides while the map is drawn");
    assert!(h.state().layout.worker.pan.is_some());
    release.send(()).unwrap();
    settle_pan(&mut h);
    assert!(h.state().layout.pan_preview.as_ref().is_some_and(|(_, m)| m.is_some()), "the map is shown when it is ready");
}

#[test]
fn a_pan_that_ends_before_its_map_is_drawn_throws_it_away() {
    let (mut h, _) = view_panning();
    let (release, hold) = mpsc::channel();
    h.state_mut().layout.worker.hold = Some((hold, Arc::new(AtomicBool::new(false))));
    h.step();
    assert!(h.state().layout.worker.pan.is_some());
    h.state_mut().layout.drag = None;
    h.step();
    release.send(()).unwrap();
    settle_pan(&mut h);
    assert!(h.state().layout.pan_preview.is_none());
    assert!(h.state().layout.worker.copy.is_none(), "the copy of a pan that ended isn't kept");
}

#[test]
fn a_pan_without_a_thread_draws_its_map_on_the_spot() {
    let mut app = app();
    app.layout.worker.refuse = true;
    let mut h = view(app);
    settle(&mut h);
    let li = h.state().session.active_layout.unwrap();
    let id = h.state().session.project.layouts[li].first_frame().unwrap();
    h.state_mut().layout.drag = Some(super::super::Drag::PanFrame(id, (0.0, 0.0)));
    h.step();
    assert!(h.state().layout.pan_preview.as_ref().is_some_and(|(_, m)| m.is_some()));
    assert!(h.state().layout.worker.pan.is_none());
}

/// A pan held on the thread: the view, with its map still to be drawn, and what lets it go on.
fn view_panning_held() -> (View, mpsc::Sender<()>) {
    let (mut h, _) = view_panning();
    let (release, hold) = mpsc::channel();
    h.state_mut().layout.worker.hold = Some((hold, Arc::new(AtomicBool::new(false))));
    h.step();
    assert!(h.state().layout.worker.pan.is_some());
    (h, release)
}

#[test]
fn a_redraw_during_a_pan_drops_the_copy_the_pan_drew_on() {
    let (mut h, release) = view_panning_held();
    h.state_mut().layout.worker.draw_again();
    h.state_mut().layout.drag = None;
    release.send(()).unwrap();
    settle_pan(&mut h);
    assert!(h.state().layout.worker.copy.is_none(), "it may predate what the redraw is for");
}

#[test]
fn a_pan_stopped_by_a_redraw_while_it_goes_on_is_drawn_again() {
    let (mut h, release) = view_panning_held();
    h.state_mut().layout.worker.draw_again();
    release.send(()).unwrap();
    settle_pan(&mut h);
    h.step();
    settle_pan(&mut h);
    assert!(h.state().layout.pan_preview.as_ref().is_some_and(|(_, m)| m.is_some()), "the preview is asked for again");
}

#[test]
fn a_pan_that_ends_before_its_map_lands_holds_the_page_until_it_has() {
    let (mut h, release) = view_panning_held();
    h.state_mut().layout.drag = None;
    h.state_mut().session.revision += 1;
    h.step();
    assert!(!h.state().page_drawing(), "no second copy of the maps beside the pan's");
    release.send(()).unwrap();
    settle_pan(&mut h);
    settle(&mut h);
    assert!(current(&h));
}

#[test]
fn low_memory_during_a_pan_drops_its_copy_too() {
    let (mut h, release) = view_panning_held();
    h.state_mut().layout.worker.release_memory();
    h.state_mut().layout.drag = None;
    release.send(()).unwrap();
    settle_pan(&mut h);
    assert!(h.state().layout.worker.copy.is_none());
}

#[test]
fn leaving_the_layout_lets_go_a_pan_under_way() {
    let (mut h, release) = view_panning_held();
    h.state_mut().layout.worker.forget();
    h.state_mut().layout.drag = None;
    assert!(!h.state().page_drawing());
    assert!(super::pan_drawing(h.state()), "its handle stays until it lands, so no page is drawn beside its copy");
    release.send(()).unwrap();
    settle_pan(&mut h);
    assert!(h.state().layout.worker.copy.is_none());
}

#[test]
fn a_pan_waits_for_a_page_drawing_rather_than_copy_the_maps_again() {
    let (mut h, release, _) = view_held(app());
    let li = h.state().session.active_layout.unwrap();
    let id = h.state().session.project.layouts[li].first_frame().unwrap();
    h.state_mut().layout.drag = Some(super::super::Drag::PanFrame(id, (0.0, 0.0)));
    h.step();
    assert!(h.state().layout.worker.pan.is_none() && h.state().layout.pan_preview.is_none());
    release.send(()).unwrap();
    settle(&mut h);
    h.step();
    assert!(h.state().layout.pan_preview.is_some(), "it starts once the page has landed");
}

#[test]
fn a_thread_refused_to_a_pan_is_said_once() {
    let mut h = view(app());
    settle(&mut h);
    // The page has its thread; the pan's is what is refused.
    h.state_mut().layout.worker.refuse = true;
    let li = h.state().session.active_layout.unwrap();
    let id = h.state().session.project.layouts[li].first_frame().unwrap();
    for _ in 0..2 {
        h.state_mut().layout.drag = Some(super::super::Drag::PanFrame(id, (0.0, 0.0)));
        h.step();
        h.state_mut().layout.drag = None;
        h.step();
    }
    assert_eq!(said(&h, "no thread could be started"), 1);
}

#[test]
fn a_bug_in_drawing_a_pan_is_said_once_and_the_page_slides() {
    let mut h = view(app());
    settle(&mut h);
    h.state_mut().layout.worker.pan_panic = true;
    let li = h.state().session.active_layout.unwrap();
    let id = h.state().session.project.layouts[li].first_frame().unwrap();
    h.state_mut().layout.drag = Some(super::super::Drag::PanFrame(id, (0.0, 0.0)));
    h.step();
    settle_pan(&mut h);
    assert_eq!(said(&h, "couldn't be drawn"), 1);
    assert!(h.state().layout.pan_preview.as_ref().is_some_and(|(_, m)| m.is_none()));
    assert!(h.state().layout.worker.copy.is_none(), "a copy left half drawn gives nothing back");
}

#[test]
fn a_bug_drawing_a_pan_is_said_in_the_interface_language() {
    crate::i18n::set_current(crate::i18n::Lang::from_code("fr").unwrap());
    let mut h = view(app());
    settle(&mut h);
    h.state_mut().layout.worker.pan_panic = true;
    let li = h.state().session.active_layout.unwrap();
    let id = h.state().session.project.layouts[li].first_frame().unwrap();
    h.state_mut().layout.drag = Some(super::super::Drag::PanFrame(id, (0.0, 0.0)));
    h.step();
    settle_pan(&mut h);
    crate::i18n::set_current(crate::i18n::Lang::EN);
    let notice = h.state().session.notices.iter().find(|n| n.text.contains("(incident ")).map(|n| n.text.clone());
    let incident = notice.as_deref().and_then(rustgis_engine::data::incident::named);
    assert!(incident.is_some_and(|i| i.message.ends_with("said in fr")), "{notice:?}");
}

#[test]
fn a_frame_of_a_missing_map_makes_no_copy_of_the_maps() {
    let mut h = view(app());
    settle(&mut h);
    let li = h.state().session.active_layout.unwrap();
    let id = h.state().session.project.layouts[li].first_frame().unwrap();
    h.state_mut().session.project.maps.clear();
    h.state_mut().layout.drag = Some(super::super::Drag::PanFrame(id, (0.0, 0.0)));
    h.step();
    assert!(h.state().layout.worker.pan.is_none());
}

/// What a frame's shape loses is said by the page's thread, once, not by the command on the
/// interface's (#6128); a drawing stopped under it leaves it to the next.
#[test]
fn what_a_command_reads_of_its_element_is_said_with_the_page() {
    // As the check words it; the page's own notice of its frames names the layout first.
    const UNSHAPED: &str = "Map Frame: the map frame is drawn as its rectangle";
    let mut app = app();
    let frame = app.session.project.layouts[app.session.active_layout.unwrap()].elements[0].id;
    let nowhere = |layer: &str| json!({"element": frame, "shape": {"layer": layer}});
    app.run("layout.update", nowhere("Nowhere")).unwrap();
    let (mut h, go, stopped) = view_held(app);
    assert_eq!(said(&h, UNSHAPED), 0, "left to the page");
    // Zoomed under, that drawing is stopped.
    h.state_mut().layout.zoom = 2.0;
    h.step();
    go.send(()).unwrap();
    settle(&mut h);
    assert!(stopped.load(Ordering::Relaxed));
    assert_eq!(said(&h, UNSHAPED), 1);
    h.state_mut().layout.redraw();
    settle(&mut h);
    assert_eq!(said(&h, UNSHAPED), 1, "once");
    // Behind Project backstage no page is drawn: the command says it itself.
    h.state_mut().ui.backstage = true;
    h.state_mut().run("layout.update", nowhere("Cities")).unwrap();
    assert_eq!(said(&h, UNSHAPED), 2);
}

/// Refused its thread, the page is drawn on the interface's and what waited is said there.
#[test]
fn what_waited_for_a_refused_thread_is_said_all_the_same() {
    let mut app = app();
    app.layout.worker.refuse = true;
    let frame = app.session.project.layouts[app.session.active_layout.unwrap()].elements[0].id;
    app.run("layout.update", json!({"element": frame, "shape": {"layer": "Nowhere"}})).unwrap();
    let mut h = view(app);
    settle(&mut h);
    let all: Vec<_> = h.state().session.notices.iter().map(|n| n.text.to_string()).collect();
    assert_eq!(said(&h, "Map Frame: the map frame is drawn as its rectangle"), 1, "{all:#?}");
}

/// A bug in drawing leaves what a command left to the page to the next drawing; one in a check is
/// said, and costs neither the page nor the drawings after it.
#[test]
fn a_bug_beside_a_check_loses_neither_it_nor_the_page() {
    const UNSHAPED: &str = "Map Frame: the map frame is drawn as its rectangle";
    let nowhere = |app: &RustGisApp| {
        let frame = app.session.project.layouts[app.session.active_layout.unwrap()].elements[0].id;
        json!({"element": frame, "shape": {"layer": "Nowhere"}})
    };
    let mut drawing = app();
    drawing.layout.worker.panic = true;
    let p = nowhere(&drawing);
    drawing.run("layout.update", p).unwrap();
    let mut h = view(drawing);
    settle(&mut h);
    assert_eq!((said(&h, "failed unexpectedly"), said(&h, UNSHAPED)), (1, 0));
    h.state_mut().layout.worker.panic = false;
    h.state_mut().run("layout.addElement", json!({"kind": "rectangle"})).unwrap();
    settle(&mut h);
    assert_eq!(said(&h, UNSHAPED), 1);

    let mut checking = app();
    checking.layout.worker.panic_checks = true;
    let p = nowhere(&checking);
    checking.run("layout.update", p).unwrap();
    let mut h = view(checking);
    settle(&mut h);
    assert!(h.state().layout.texture.is_some() && current(&h), "the page is shown");
    h.state_mut().layout.redraw();
    settle(&mut h);
    assert_eq!((said(&h, "failed unexpectedly"), said(&h, UNSHAPED)), (1, 0), "said once, not made again");
}

/// An app whose layout has a profile it can't draw, its frame away from the raster.
fn with_undrawn_profile() -> RustGisApp {
    use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
    let mut app = app();
    let gt = GeoTransform { origin_x: 0.0, origin_y: 4.0, pixel_width: 1.0, pixel_height: -1.0 };
    let raster = Raster::new("DEM", 4, 4, vec![vec![1.0; 16]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    app.session.map_mut().add_raster("DEM", rustgis_engine::map::RasterLayer::from_path(raster, "dem.tif"));
    let frame = app.session.project.layouts[app.session.active_layout.unwrap()].elements[0].id;
    app.run("layout.update", json!({"element": frame, "center": [120, -40], "scale": 5e6})).unwrap();
    app.run("layout.addElement", json!({"kind": "section", "at": [120, -40]})).unwrap();
    app.run("layout.addElement", json!({"kind": "profile"})).unwrap();
    app
}

/// What the Layout view says of a profile from the page it drew carries its loss code (#6163).
#[test]
fn the_views_own_profile_notice_has_its_loss_code() {
    let mut app = with_undrawn_profile();
    let frame = app.session.project.layouts[app.session.active_layout.unwrap()].elements[0].id;
    // Over the raster, where the profile is drawn whole.
    app.run("layout.update", json!({"element": frame, "center": [2, 2], "scale": 5e5})).unwrap();
    app.run("layout.update", json!({"element": frame, "section": {"name": "A", "at": [2, 2]}})).unwrap();
    let mut h = view(app);
    settle(&mut h);
    // Moving the frame reads no profile again: only the page drawn next says it.
    h.state_mut().session.notices.clear();
    h.state_mut().run("layout.update", json!({"element": frame, "center": [120, -40]})).unwrap();
    assert_eq!(said(&h, "profile(s)"), 0, "the command says nothing of it");
    settle(&mut h);
    let notices = h.state().session.notices.iter().filter(|n| n.text.starts_with("1 profile(s) not drawn"));
    let codes: Vec<_> = notices.map(|n| n.loss().map(|c| c.spec().id)).collect();
    assert_eq!(codes, [Some("dropped.profile")]);
}

/// Why a profile isn't drawn is said once by the check its command left and the page beside it,
/// drawn on the thread or, the thread refused, on the interface's; and said though Project is open
/// when the drawing lands.
#[test]
fn a_command_and_its_page_say_once_that_a_profile_is_not_drawn() {
    const UNDRAWN: &str = "1 profile(s) not drawn";
    for refuse in [false, true] {
        let mut app = with_undrawn_profile();
        app.layout.worker.refuse = refuse;
        let mut h = view(app);
        settle(&mut h);
        assert_eq!(said(&h, UNDRAWN), 1, "refused: {refuse}");
    }
    // Landed behind Project, where nothing shows the page.
    let mut h = once_drawn(with_undrawn_profile(), |h| {
        let ctx = h.ctx.clone();
        h.state_mut().ui.backstage = true;
        super::release(h.state_mut(), &ctx);
        assert!(!h.state().page_drawing() && h.state().layout.texture.is_none());
        assert_eq!(said(h, UNDRAWN), 1, "behind Project");
        h.state_mut().ui.backstage = false;
    });
    settle(&mut h);
    assert!(h.state().layout.texture.is_some());
    assert_eq!(said(&h, UNDRAWN), 1, "not again with the page");
}

/// Runs `then` on the view once its first drawing is done, before a frame takes it.
fn once_drawn(app: RustGisApp, then: impl FnOnce(&mut View)) -> View {
    let (mut h, go, _) = view_held(app);
    go.send(()).unwrap();
    let flight = h.state_mut().layout.worker.flight.as_mut().unwrap();
    let done = flight.done.recv().unwrap();
    let (reply, landing) = mpsc::channel();
    reply.send(done).unwrap();
    flight.done = landing;
    then(&mut h);
    settle(&mut h);
    h
}

/// A drawing let go after its checks were made: a bug in one is still said, and what one found on
/// cells replaced since is left to the next drawing.
#[test]
fn checks_made_before_a_drawing_was_let_go_are_not_lost() {
    const UNSHAPED: &str = "Map Frame: the map frame is drawn as its rectangle";
    let asked = |panic: bool| {
        let mut app = app();
        app.layout.worker.panic_checks = panic;
        let frame = app.session.project.layouts[app.session.active_layout.unwrap()].elements[0].id;
        app.run("layout.update", json!({"element": frame, "shape": {"layer": "Nowhere"}})).unwrap();
        app
    };
    let h = once_drawn(asked(true), |h| h.state().layout.worker.flight.as_ref().unwrap().stop.store(true, Ordering::Relaxed));
    assert_eq!((said(&h, "failed unexpectedly"), said(&h, UNSHAPED)), (1, 0));
    // Were the first drawing's taken, the second would have none to fail in.
    let h = once_drawn(asked(false), |h| {
        h.state_mut().layout.worker.panic_checks = true;
        h.state_mut().layout.redraw();
    });
    assert_eq!((said(&h, "failed unexpectedly"), said(&h, UNSHAPED)), (1, 0));
}

#[test]
fn polygon_preview_on_the_worker_leaves_the_saved_text_alone() {
    let mut app = app();
    let id = app
        .run(
            "layout.addElement",
            json!({"kind":"text","text":"M","w":40,"h":10,
        "flowPolygon":[[0,0],[1,0],[1,1],[0,1]]}),
        )
        .unwrap()["element"]
        .as_u64()
        .unwrap() as u32;
    let li = app.session.active_layout.unwrap();
    let saved = app.session.project.layouts[li].clone();
    app.layout.selected = Some(id);
    app.layout.typing.insert((li, id, super::super::format::Field::Own("text")), "paragraph ".repeat(40));
    let mut h = view(app);
    settle(&mut h);
    assert!(h.state().layout.text_losses.as_ref().is_some_and(|(_, losses)| losses.iter().any(|l| l.id == id && l.flow.is_some())));
    assert_eq!(h.state().session.project.layouts[li], saved);
}
