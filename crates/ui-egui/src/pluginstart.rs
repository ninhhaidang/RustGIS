//! A plugin command the user asks for in the interface starts a frame or two later, so the window
//! first shows that it is running (#1319): the command may wait for a server on this thread (unless
//! it is waiting in `layer.addUrl` or `service.add`, which leave that to the frame loop), and
//! nothing is drawn until it has finished. Clicks made meanwhile, which the window system holds
//! until then, are dropped, so a second click out of impatience doesn't run it again. Scripts, the
//! AI Assistant and attached agents run commands at once ([`RustGisApp::run`]).
//!
//! A command that isn't a plugin's, asked for during the wait, runs first. One that replaces the
//! project takes the commands waiting with it, and says so: they name the old project's layers.
//!
//! A plugin command's `cube.reduce` or `cube.trend` on a STAC collection doesn't hold the frame
//! for its slices either (#3183): they are read on a thread, shown in the status bar with their
//! progress and Cancel, and the command runs again once they have landed (`run_again`).

use crate::{RustGisApp, i18n};
use serde_json::Value;
use std::collections::VecDeque;
use std::time::Duration;

/// Frames drawn before a command runs: the one it was asked in may have drawn the status bar
/// already, so the next is the one that shows it.
const FRAMES_SHOWN: u8 = 2;

/// A run this long has clicks held for it that were meant for a window that wasn't answering.
#[cfg(not(test))]
const STALE_AFTER: Duration = Duration::from_millis(150);
/// In tests, every run: the commands there are quick.
#[cfg(test)]
const STALE_AFTER: Duration = Duration::ZERO;

struct Start {
    id: String,
    params: Value,
    prepared: rustgis_engine::policy::PreparedCommand,
    frames: u8,
    /// The project it was asked for in ([`rustgis_engine::Session::opened`]).
    opened: u64,
}

#[derive(Default)]
pub struct State {
    waiting: VecDeque<Start>,
    /// A command that took long has just run: the clicks arriving next were made during it.
    clicks_stale: bool,
}

/// Leaves plugin command `id` to start once the window has shown it. The same command with the
/// same parameters, already waiting to start or for what it asked of the web, isn't asked twice:
/// the status bar says it is running.
pub(crate) fn ask(app: &mut RustGisApp, id: &str, params: Value) -> Result<(), String> {
    if app.session.plugin_command_waits(id, &params) {
        return Ok(());
    }
    let opened = app.session.opened;
    if let Some(start) = app.ui.plugin_start.waiting.iter_mut().find(|s| s.id == id && s.params == params && s.opened == opened) {
        if !start.prepared.is_current() {
            let prepared = app.session.prepare_command(id, &params)?;
            start.prepared = prepared;
            start.frames = 0;
        }
        return Ok(());
    }
    let prepared = app.session.prepare_command(id, &params)?;
    app.ui.plugin_start.waiting.push_back(Start { id: id.to_string(), params, prepared, frames: 0, opened });
    Ok(())
}

/// Drops the commands asked for in a project another has replaced, and says which: they would act
/// on a namesake in the new one.
fn drop_replaced(app: &mut RustGisApp) {
    let opened = app.session.opened;
    let (kept, dropped): (VecDeque<_>, VecDeque<_>) =
        std::mem::take(&mut app.ui.plugin_start.waiting).into_iter().partition(|s| s.opened == opened);
    app.ui.plugin_start.waiting = kept;
    if !dropped.is_empty() {
        let commands = dropped.iter().map(|s| title(app, &s.id)).collect::<Vec<_>>().join(", ");
        app.session.notify(i18n::fmt("Not run, because another project opened: {commands}.", &[("commands", &commands)]), true);
    }
}

/// Runs the command that has been shown. Its errors are notices, as for any command.
///
/// Not while a pointer button is down, or in the frame it comes up: the run would swallow that
/// release ([`RustGisApp::drop_stale_clicks`]), and egui would hold the button down until the next
/// click. The click that release makes reaches [`ask`] after this, in the frame's drawing, and
/// finds the command still waiting. A window that has lost focus doesn't wait: the release may
/// never come, and egui clears no button then. Should it come, it isn't swallowed: a run begun with
/// a button down drops no clicks.
pub(crate) fn run_next(app: &mut RustGisApp, ctx: &egui::Context) {
    drop_replaced(app);
    if app.ui.plugin_start.waiting.front().is_none_or(|s| s.frames < FRAMES_SHOWN)
        || ctx.input(|i| i.focused && (i.pointer.any_down() || i.pointer.any_released()))
    {
        return;
    }
    let Some(start) = app.ui.plugin_start.waiting.pop_front() else { return };
    let held = ctx.input(|i| i.pointer.any_down());
    let began = web_time::Instant::now();
    let dialog = crate::plugindialog::asked(app, &start.id, &start.params);
    let answer = app.run_prepared(&start.id, start.params, start.prepared);
    if dialog {
        crate::plugindialog::answered(app, &start.id, &answer);
    }
    crate::pluginpanel::open_if_asked(app, &start.id, &answer);
    app.ui.plugin_start.clicks_stale = !held && began.elapsed() >= STALE_AFTER;
}

/// Whether plugin command `id` with `params` waits to start, or waits off the frame for what it
/// asked of the web.
pub(crate) fn waits(app: &RustGisApp, id: &str, params: &Value) -> bool {
    app.ui.plugin_start.waiting.iter().any(|s| s.id == id && s.params == *params) || app.session.plugin_command_waits(id, params)
}

/// Runs again the commands whose downloads have come in. A long run holds clicks too, and one of
/// them could run the command once more, so they go as [`run_next`]'s do; nothing else may ask for
/// the frame that drops them.
pub(crate) fn run_again(app: &mut RustGisApp, ctx: &egui::Context) {
    let held = ctx.input(|i| i.pointer.any_down());
    let began = web_time::Instant::now();
    let ran = app.session.poll_plugin_retries();
    for (id, answer) in &ran {
        crate::plugindialog::answered(app, id, answer);
        crate::pluginpanel::not_opened_after_waiting(app, id, answer);
    }
    if !ran.is_empty() && !held && began.elapsed() >= STALE_AFTER {
        app.ui.plugin_start.clicks_stale = true;
        ctx.request_repaint();
    }
}

/// At the end of a frame: a command waiting has been shown once more, with a busy cursor, and
/// another frame is wanted (nothing else may ask for one).
pub(crate) fn frame_drawn(app: &mut RustGisApp, ctx: &egui::Context) {
    if let Some(start) = app.ui.plugin_start.waiting.front_mut() {
        start.frames = start.frames.saturating_add(1);
        ctx.set_cursor_icon(egui::CursorIcon::Wait);
        ctx.request_repaint();
    }
}

/// What the status bar says while a command waits to start, or waits off the frame for what it
/// asked of the web: `Running BrasilData: Solos…`. While it waits off the frame, an error said
/// since it began to wait goes first.
pub(crate) fn running(app: &RustGisApp) -> Option<String> {
    let id = app.ui.plugin_start.waiting.front().map(|s| s.id.as_str()).or_else(|| app.session.plugin_command_waiting())?;
    Some(i18n::fmt("Running {command}…", &[("command", &title(app, id))]))
}

/// A plugin command as the user knows it: `BrasilData: Solos`; another command by its label.
pub(crate) fn title(app: &RustGisApp, id: &str) -> String {
    let plugin = rustgis_engine::plugins::split_id(id).and_then(|(plugin, item)| Some((rustgis_engine::plugins::get(plugin)?, item)));
    plugin.map_or_else(
        // A command of the app's own (a data cube summary asked for directly, #3883): its label.
        || app.session.registry.get(id).map_or_else(|| id.to_string(), |c| tl_raw!(c.label).to_string()),
        |(p, item)| {
            let m = &p.manifest;
            let label = m.commands.iter().find(|c| c.id == item).map_or(item, |c| m.translate(app.lang().code(), &c.label));
            i18n::fmt("{plugin}: {command}", &[("plugin", &m.name), ("command", &label.replace('\n', " "))])
        },
    )
}

impl RustGisApp {
    /// Before a frame, from the window: drops the clicks made during a long plugin command, press
    /// and release alike, so none is half taken. It only follows a run begun with no button down,
    /// so this drops no release of a press egui has seen (`run_next`); a release left for the next
    /// frame, its press dropped, is no click to egui.
    ///
    /// These events carry no time, and the window reads them in one batch: a click made after the
    /// command returned, before this frame's input was read, goes with them. That frame comes right
    /// after the one that ran the command, as egui repaints twice for `frame_drawn`'s request, so
    /// this is a frame's time at most.
    pub fn drop_stale_clicks(&mut self, input: &mut egui::RawInput) {
        if std::mem::take(&mut self.ui.plugin_start.clicks_stale) {
            input.events.retain(|e| !matches!(e, egui::Event::PointerButton { .. }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, pos2, vec2};
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::plugins;
    use serde_json::json;

    fn launch(plugin: &str) -> egui_kittest::Harness<'static, RustGisApp> {
        launch_with_permissions(plugin, &["edit"])
    }

    fn launch_with_permissions(plugin: &str, permissions: &[&str]) -> egui_kittest::Harness<'static, RustGisApp> {
        let pkg = plugins::Package::from_zip(&plugins::testing::package(plugin, permissions)).unwrap();
        plugins::load(pkg, "test").unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 860.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            RustGisApp::with_sample(),
        );
        h.run();
        h
    }

    fn rename(from: &str, to: &str) -> Value {
        json!({"op": "layer.rename", "params": {"layer": from, "name": to}})
    }

    #[test]
    fn separate_downloads_each_frame_their_own_points() {
        let _turn = crate::fetching::turn();
        use rustgis_engine::render::rustgis_tiles::cache;
        use std::sync::{Arc, Mutex};
        let held = Arc::new(Mutex::new(Vec::new()));
        let callbacks = held.clone();
        cache::set_fetcher(move |_, done| callbacks.lock().unwrap().push(done));
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        for (name, rows) in [("West", "-62,0\n-60,2\n-58,0"), ("East", "58,2\n60,0\n62,2\n60,4")] {
            let url = format!("https://example.org/{name}.csv");
            app.add_url(&json!({"url":url,"name":name,"x":"east","y":"north","zoom":true}), None, None).unwrap();
            let done = held.lock().unwrap().pop().unwrap();
            done(Ok(format!("east,north\n{rows}\n").into_bytes()));
            app.poll_data_downloads();
            assert!(app.session.map().layer_by_name(name).is_some());
            let center = app.session.map().camera.center.x;
            assert!(if name == "West" { center < 0.0 } else { center > 0.0 }, "{name}: {center}");
        }
    }

    #[test]
    fn link_downloads_frame_once_in_landing_order() {
        let _turn = crate::fetching::turn();
        use rustgis_engine::render::rustgis_tiles::cache;
        use std::sync::{Arc, Mutex};
        let held = Arc::new(Mutex::new(Vec::new()));
        let callbacks = held.clone();
        cache::set_fetcher(move |_, done| callbacks.lock().unwrap().push(done));
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let saved = serde_json::to_string(&app.session.project).unwrap();
        let west = "https://example.org/west.csv".to_string();
        let east = "https://example.org/east.csv".to_string();
        let land = |app: &mut RustGisApp, index: usize, rows: &str| {
            let done = held.lock().unwrap().remove(index);
            done(Ok(format!("longitude,latitude\n{rows}\n").into_bytes()));
            app.poll_data_downloads();
            app.session.map().camera
        };
        app.add_link_data(vec![west.clone(), east.clone()], true);
        let east_view = land(&mut app, 1, "58,2\n62,4");
        assert!(east_view.center.x > 0.0);
        // A separate add of the very same address is not part of the link.
        app.add_url(&json!({"url":west,"zoom":true}), None, None).unwrap();
        let west_view = land(&mut app, 1, "-62,0\n-58,2");
        assert!(west_view.center.x < 0.0);
        assert_eq!(land(&mut app, 0, "-45,0\n-41,2"), west_view);
        assert_eq!(app.session.map().layers.len(), 3);
        app.add_link_data(vec![east.clone()], false);
        assert_eq!(land(&mut app, 0, "58,2\n62,4"), west_view);
        app.add_link_data(vec![east.clone(), west.clone()], true);
        assert_eq!(land(&mut app, 0, "58,2\n62,4"), east_view);
        assert_eq!(land(&mut app, 0, "-62,0\n-58,2"), east_view);

        assert!(app.ui.data_links.is_empty());
        app.add_link_data(vec![west.clone(), east.clone()], true);
        let fail = held.lock().unwrap().remove(0);
        fail(Err("no data".into()));
        app.poll_data_downloads();
        assert_eq!(app.ui.data_links.len(), 1);
        assert!(land(&mut app, 0, "-62,0\n-58,2").center.x < 0.0);
        assert!(app.ui.data_links.is_empty());
        for (command, params) in [("project.new", Value::Null), ("project.openText", json!({"text":saved}))] {
            app.add_link_data(vec![west.clone(), east.clone()], true);
            assert!(land(&mut app, 0, "-62,0\n-58,2").center.x < 0.0);
            app.run(command, params).unwrap();
            assert!(app.ui.data_links.is_empty());
            let initial = app.session.map().camera;
            assert_eq!(land(&mut app, 0, "58,2\n62,4"), initial);
            assert!(app.session.map().layers.is_empty());
            app.add_url(&json!({"url":east,"zoom":true}), None, None).unwrap();
            assert!(land(&mut app, 0, "58,2\n62,4").center.x > 0.0);
        }
    }

    /// A file read in place (a COG, a PMTiles archive) is one of its link's files: it zooms the map
    /// only when none before it did, and none after it does.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn files_read_in_place_zoom_with_the_rest_of_their_link() {
        let _turn = crate::fetching::turn();
        use rustgis_engine::render::rustgis_tiles::cache;
        use std::sync::{Arc, Mutex};
        let cog = rustgis_engine::data::raster::cog::example(512, 256);
        let held = Arc::new(Mutex::new(Vec::new()));
        let callbacks = held.clone();
        cache::set_fetcher(move |url, done| {
            let url = cache::split_download_limit(&url).0.to_string();
            let Some((address, range)) = url.split_once("#rustgis-range=") else {
                return callbacks.lock().unwrap().push(done);
            };
            if !address.ends_with(".tif") {
                return; // The archive's header never comes.
            }
            let mut ends = range.split(['-', ',']).filter_map(|n| n.parse::<usize>().ok());
            let (first, last) = (ends.next().unwrap_or(0), ends.next().unwrap_or(usize::MAX));
            let end = last.saturating_add(1).min(cog.len());
            done(Ok(cog.get(first..end).unwrap_or_default().to_vec()));
        });
        cache::set_header(|_, _, done| done(Ok(cache::Head::default())));
        let started = |files: &[&str]| {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            app.add_link_data(files.iter().map(|f| format!("https://example.org/{f}")).collect(), true);
            app
        };
        let csv = |app: &mut RustGisApp| {
            let done = held.lock().unwrap().remove(0);
            done(Ok(b"longitude,latitude\n-62,0\n-58,2\n".to_vec()));
            app.poll_data_downloads();
            app.session.map().camera
        };
        let in_place = |app: &mut RustGisApp| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !app.ui.cog_probes.is_empty() {
                assert!(std::time::Instant::now() < deadline, "the raster didn't land: {:?}", app.session.notices);
                app.poll_data_downloads();
                std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: the probe lands off the frame
            }
            app.session.map().camera
        };
        // The raster first: the points leave its view.
        let mut app = started(&["place-a.tif", "west-a.csv"]);
        let first = app.session.map().camera;
        let raster = in_place(&mut app);
        assert_ne!(raster, first, "{:?}", app.session.notices);
        assert_eq!(csv(&mut app), raster);
        assert_eq!(app.session.map().layers.len(), 2);
        assert!(app.ui.data_links.is_empty());
        // An archive that goes on another map than the one in view, a drawing's, has moved
        // nothing yet: the points still zoom. A raster there has.
        let beside_a_drawing = |files: [&str; 2]| {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            app.run("layer.addDataText", json!({"text": "longitude,latitude\n1,2\n", "fileName": "drawing.csv"})).unwrap();
            app.session.map_mut().projection = rustgis_engine::map::Projection::Engineering;
            app.add_link_data(files.map(|f| format!("https://example.org/{f}")).to_vec(), true);
            app
        };
        let mut app = beside_a_drawing(["other.pmtiles", "west-o.csv"]);
        assert_eq!(app.session.project.maps.len(), 2, "{:?}", app.session.notices);
        let waiting = app.session.map().camera;
        assert_ne!(csv(&mut app), waiting);
        let mut app = beside_a_drawing(["place-o.tif", "west-p.csv"]);
        let raster = in_place(&mut app);
        assert_eq!(app.session.project.maps.len(), 2, "{:?}", app.session.notices);
        assert_eq!(csv(&mut app), raster);
        // The points first: the raster leaves theirs. (Its probe isn't looked at meanwhile.)
        let mut app = started(&["place-b.tif", "west-b.csv"]);
        let waiting = std::mem::take(&mut app.ui.cog_probes);
        let points = csv(&mut app);
        assert!(points.center.x < 0.0 && points != raster);
        app.ui.cog_probes = waiting;
        assert_eq!(in_place(&mut app), points);
        assert_eq!(app.session.map().layers.len(), 2);

        // An archive whose header hasn't come leaves the zoom to the next file, and one that has
        // framed the map meanwhile doesn't.
        let mut app = started(&["tiles-a.pmtiles", "west-c.csv"]);
        assert!(csv(&mut app).center.x < 0.0, "{:?}", app.session.notices);
        let mut app = started(&["tiles-b.pmtiles", "west-d.csv"]);
        app.session.map_mut().camera.center.x += 1000.0;
        let framed = app.session.map().camera;
        assert_eq!(csv(&mut app), framed);
    }

    #[test]
    fn link_downloads_keep_their_group_after_a_header_probe() {
        let _turn = crate::fetching::turn();
        use rustgis_engine::render::rustgis_tiles::cache;
        use std::sync::{Arc, Mutex};
        let held = Arc::new(Mutex::new(Vec::new()));
        let callbacks = held.clone();
        cache::set_fetcher(move |_, done| callbacks.lock().unwrap().push(done));
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let west = "https://example.org/probe-west.csv".to_string();
        // An address with no extension falls back to downloading the whole file.
        cache::set_header(|_, _, done| done(Ok(cache::Head::default())));
        app.add_link_data(vec!["https://example.org/probe-east".into(), west.clone()], true);
        assert_eq!(app.ui.cog_probes.len(), 1);
        let header = held.lock().unwrap().remove(0);
        header(Err("no header".into()));
        app.poll_data_downloads();
        assert!(app.ui.cog_probes.is_empty());
        let first = held.lock().unwrap().remove(0);
        first(Ok(b"longitude,latitude\n-62,0\n-58,2\n".to_vec()));
        app.poll_data_downloads();
        let camera = app.session.map().camera;
        assert!(camera.center.x < 0.0);
        let second = held.lock().unwrap().remove(0);
        second(Ok(br#"{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[60,4]}}"#.to_vec()));
        app.poll_data_downloads();
        assert_eq!(app.session.map().layers.len(), 2);
        assert_eq!(app.session.map().camera, camera);
        assert!(app.ui.data_links.is_empty());

        app.add_link_data(vec![west.clone(), west], true);
        app.cancel_download(app.ui.downloads[0].id);
        let last = held.lock().unwrap().pop().unwrap();
        last(Err("no data".into()));
        app.poll_data_downloads();
        assert!(app.ui.data_links.is_empty());
    }

    /// Queued plugins leave owned URL requests to the app; string zoom options survive delivery.
    // The engine's hook letting plugins reach the test server exists only in debug test builds.
    #[cfg(debug_assertions)]
    #[test]
    fn queued_plugin_downloads_keep_their_claim_and_zoom() {
        // The plugin's downloads come from this computer (a test server or address).
        rustgis_engine::cmd::plugins::fetch::plugins_reach_this_computer();
        let _turn = crate::fetching::turn();
        use rustgis_engine::render::rustgis_tiles::cache;
        use std::sync::{Arc, Mutex};
        let held = Arc::new(Mutex::new(Vec::new()));
        let callbacks = held.clone();
        cache::set_fetcher(move |url, done| callbacks.lock().unwrap().push((url, done)));
        let mut h = launch_with_permissions("ui-queued-url", &["edit", "network"]);
        let camera = h.state().session.map().camera;
        for zoom in ["false", "true", "on", "yes", "auto"] {
            let name = format!("Places {zoom}");
            let url = format!("http://127.0.0.1:9/queued-{zoom}.csv");
            let params = json!({"url":url,"name":name,"x":"east","y":"north","zoom":zoom});
            let mark = h.state().session.notice_mark();
            h.state_mut().run_by_user("plugin:ui-queued-url/f", json!({"op":"layer.addUrl","params":params})).unwrap();
            h.step();
            h.step();
            assert!(running(h.state()).is_some());
            run_next(h.state_mut(), &egui::Context::default());
            // It has run, and the status bar says it runs until its download is in (#1319).
            assert!(h.state().ui.plugin_start.waiting.is_empty());
            assert!(running(h.state()).is_some());
            assert!(held.lock().unwrap().is_empty(), "dispatch queues the request before any send");
            let requests = h.state_mut().session.take_url_requests();
            assert_eq!(requests.len(), 1, "the queued plugin leaves an opaque request for the frame loop");
            let request = &requests[0];
            // The opaque engine request adds its receipt; every caller option stays exact.
            let receipt = request.params()["request"].as_u64().filter(|number| *number > 0).unwrap();
            let mut expected = params.clone();
            expected["anonymous"] = json!(true);
            expected["request"] = json!(receipt);
            assert_eq!(request.params(), &expected, "the claim preserves the caller's options, anonymous reads and engine receipt");
            let app = h.state_mut();
            app.session.map_mut().camera = camera;
            app.add_url(request.params(), Some(request), None).unwrap();
            let (asked, done) = held.lock().unwrap().pop().unwrap();
            let (asked, limit) = cache::split_download_limit(&asked);
            assert_eq!(asked, url);
            assert_eq!(limit, Some(cache::MAX_DOWNLOAD));
            assert_eq!(app.ui.downloads[0].params["zoom"], zoom, "completion preserves the claim's JSON representation");
            assert_eq!(app.ui.downloads[0].params["request"], receipt, "completion retains the opaque request's exact receipt");
            done(Ok(b"east,north\n1,2\n3,4\n".to_vec()));
            app.poll_data_downloads();
            let places = app.session.map().layer_by_name(&name).unwrap();
            assert_eq!(places.dataset.features.len(), 2);
            assert!(places.anonymous);
            assert!(places.connection.is_empty());
            // Text it can't read is read as false and said (#1600); the rest says nothing of it.
            let unread = app.session.notices_since(mark).iter().filter(|n| n.text.contains("zoom = \"auto\" (read as false)")).count();
            assert_eq!(unread, usize::from(zoom == "auto"), "{zoom}: {:?}", app.session.notices_since(mark));
            if matches!(zoom, "false" | "auto") {
                assert_eq!(app.session.map().camera, camera, "false and unreadable text keep the view");
            } else {
                assert!(app.session.map().camera.res < camera.res, "true, on and yes frame the new points");
            }
            assert!(app.ui.downloads.is_empty());
            assert!(!app.session.notices_since(mark).iter().any(|n| n.error), "{:?}", app.session.notices_since(mark));
        }
        plugins::unload("ui-queued-url");
    }

    /// A queued plugin command's parameters are put back in logical order, as any command's are.
    #[test]
    fn a_queued_command_keeps_logical_order() {
        let mut h = launch("ui-pinned-marks");
        // No Persian font is needed to read the layer's name.
        h.ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
        let shown = crate::i18n::display("رود Streams");
        h.state_mut().run_by_user("plugin:ui-pinned-marks/f", rename("Rivers", &shown)).unwrap();
        h.run();
        assert!(h.state().session.map().layer_by_name("رود Streams").is_some());
        plugins::unload("ui-pinned-marks");
    }

    /// The delay never transfers an admitted command to another load with the same plugin id.
    #[test]
    fn a_queued_command_refuses_a_replacement_plugin_load() {
        let mut h = launch("ui-pinned");
        let mark = h.state().session.notice_mark();
        h.state_mut().run_by_user("plugin:ui-pinned/f", rename("Rivers", "Streams")).unwrap();
        plugins::unload("ui-pinned");
        let pkg = plugins::Package::from_zip(&plugins::testing::package("ui-pinned", &["edit"])).unwrap();
        plugins::load(pkg, "test").unwrap();
        h.run();
        assert!(h.state().session.map().layer_by_name("Rivers").is_some());
        assert!(h.state().session.map().layer_by_name("Streams").is_none());
        assert!(h.state().session.notices_since(mark).iter().any(|n| n.error));
        assert!(running(h.state()).is_none());
        plugins::unload("ui-pinned");
        let mark = h.state().session.notice_mark();
        assert!(h.state_mut().run_by_user("plugin:ui-pinned/f", rename("Rivers", "Streams")).is_err());
        assert_eq!(h.state().session.notices_since(mark).iter().filter(|n| n.error).count(), 1, "preparation failures are reported too");
        assert!(running(h.state()).is_none());
    }

    #[test]
    fn a_fresh_click_replaces_a_stale_queued_plugin_load() {
        let mut h = launch("ui-pinned-retry");
        let id = "plugin:ui-pinned-retry/f";
        let params = rename("Rivers", "Streams");
        let mark = h.state().session.notice_mark();
        h.state_mut().run_by_user(id, params.clone()).unwrap();
        h.state_mut().run_by_user(id, params.clone()).unwrap();
        assert_eq!(h.state().ui.plugin_start.waiting.len(), 1, "current identical clicks still deduplicate");
        plugins::unload("ui-pinned-retry");
        let pkg = plugins::Package::from_zip(&plugins::testing::package("ui-pinned-retry", &["edit"])).unwrap();
        plugins::load(pkg, "test").unwrap();
        h.state_mut().run_by_user(id, params).unwrap();
        assert_eq!(h.state().ui.plugin_start.waiting.len(), 1, "the explicit retry replaces the stale start");
        h.run();
        assert!(h.state().session.map().layer_by_name("Rivers").is_none());
        assert!(h.state().session.map().layer_by_name("Streams").is_some());
        assert!(!h.state().session.notices_since(mark).iter().any(|n| n.error));
        assert!(running(h.state()).is_none());
        plugins::unload("ui-pinned-retry");
    }

    /// Asked for by the user, a command runs only after a frame has said so; asked twice, once.
    #[test]
    fn a_command_is_shown_running_before_it_runs() {
        let mut h = launch("ui-start");
        let id = "plugin:ui-start/f";
        let mark = h.state().session.notice_mark();
        h.state_mut().run_by_user(id, rename("Rivers", "Streams")).unwrap();
        h.state_mut().run_by_user(id, rename("Rivers", "Streams")).unwrap();
        h.step();
        assert!(h.state().session.map().layer_by_name("Rivers").is_some(), "not yet");
        h.step();
        assert!(h.state().session.map().layer_by_name("Rivers").is_some(), "not before it is shown");
        assert!(running(h.state()).is_some_and(|t| t.starts_with("Running") && t.contains("ui-start")), "{:?}", running(h.state()));
        let _ = h.get_by_label_contains("Running");
        h.run();
        assert!(h.state().session.map().layer_by_name("Streams").is_some());
        // Run again, it would find no Rivers.
        assert!(!h.state().session.notices_since(mark).iter().any(|n| n.error), "run once");
        assert!(running(h.state()).is_none());
        plugins::unload("ui-start");
    }

    /// Another command asked for meanwhile runs after it, in turn; `run` (scripts, the assistant)
    /// doesn't wait.
    #[test]
    fn commands_asked_for_run_in_turn() {
        let mut h = launch("ui-turn");
        let id = "plugin:ui-turn/f";
        h.state_mut().run_by_user(id, rename("Rivers", "Streams")).unwrap();
        h.state_mut().run_by_user(id, rename("Streams", "Brooks")).unwrap();
        h.run();
        assert!(h.state().session.map().layer_by_name("Brooks").is_some());
        h.state_mut().run(id, rename("Brooks", "Creeks")).unwrap();
        assert!(h.state().session.map().layer_by_name("Creeks").is_some());
        plugins::unload("ui-turn");
    }

    /// The window answers while a command waits for the web, so a click can reach it: the same
    /// command isn't started over, and another, or the same with other parameters, is (#1319).
    #[test]
    fn a_command_waiting_for_the_web_isnt_asked_again() {
        let pkg = plugins::Package::from_zip(&plugins::testing::package("ui-again-asked", &["edit", "network"])).unwrap();
        plugins::load(pkg, "test").unwrap();
        let mut app = RustGisApp::with_sample();
        let (id, params) = ("plugin:ui-again-asked/f", json!({"op": "layer.addUrl", "params": {"url": "https://x.org/a.csv"}}));
        app.run(id, params.clone()).unwrap();
        assert!(app.session.plugin_retries_waiting());
        ask(&mut app, id, params).unwrap();
        assert!(app.ui.plugin_start.waiting.is_empty());
        ask(&mut app, id, json!({"op": "layer.addUrl", "params": {"url": "https://x.org/b.csv"}})).unwrap();
        assert_eq!(app.ui.plugin_start.waiting.len(), 1);
        plugins::unload("ui-again-asked");
    }

    /// A summary a plugin command left to read off the frame shows in the status bar, naming the
    /// command, with its progress; its Cancel stops it, and the window answers meanwhile (#3183).
    #[test]
    fn a_summary_read_off_the_frame_shows_with_its_cancel() {
        let mut h = launch("ui-summary");
        let id = h.state_mut().session.start_test_summary("plugin:ui-summary/f");
        h.step();
        h.step();
        let _ = h.get_by_label_contains("Reading for Test ui-summary: Forward");
        // Its progress, told from its thread.
        let started = web_time::Instant::now();
        while h.state().session.plugin_summaries()[0].done == 0 && started.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(5)); // test-wait: the read's thread tells its progress when it starts
        }
        assert_eq!(h.state().session.plugin_summaries()[0].done, 1);
        h.get_by_label("Cancel").click();
        h.step();
        assert!(h.state().session.plugin_summaries().iter().all(|s| s.id == id && s.cancelled));
        // It stops between slices, and is gone from the status bar.
        let started = web_time::Instant::now();
        while !h.state().session.plugin_summaries().is_empty() && started.elapsed() < Duration::from_secs(30) {
            h.step();
            std::thread::sleep(Duration::from_millis(5)); // test-wait: the cancelled read ends on its thread, polled as the frame loop polls it
        }
        assert!(h.state().session.plugin_summaries().is_empty());
        h.step();
        assert!(h.query_by_label_contains("Reading for").is_none());
        plugins::unload("ui-summary");
    }

    /// Clicks are dropped once, after a long run; what the pointer did otherwise stays.
    #[test]
    fn clicks_made_during_a_long_run_are_dropped_once() {
        let mut app = RustGisApp::with_sample();
        let at = pos2(10.0, 10.0);
        let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let events = || vec![Event::PointerMoved(at), button(true), button(false)];
        let mut input = egui::RawInput { events: events(), ..Default::default() };
        app.drop_stale_clicks(&mut input);
        assert_eq!(input.events.len(), 3, "none stale");
        app.ui.plugin_start.clicks_stale = true;
        app.drop_stale_clicks(&mut input);
        assert_eq!(input.events, vec![Event::PointerMoved(at)]);
        let mut input = egui::RawInput { events: events(), ..Default::default() };
        app.drop_stale_clicks(&mut input);
        assert_eq!(input.events.len(), 3, "only those of that run");
    }

    /// A button held when a command comes to start: it waits for the release, and a frame more.
    /// Run while the button was down, the release would come in the frame whose clicks are
    /// dropped, and egui would keep the button down until the next click.
    #[test]
    fn a_command_waits_for_a_held_button() {
        let mut h = launch("ui-held");
        let id = "plugin:ui-held/f";
        let at = pos2(700.0, 400.0);
        let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        h.event(Event::PointerMoved(at));
        h.event(button(true));
        h.step();
        h.state_mut().run_by_user(id, rename("Rivers", "Streams")).unwrap();
        for _ in 0..4 {
            h.step();
        }
        // What a long run leaves behind, if it has run.
        let ran = h.state().session.map().layer_by_name("Streams").is_some();
        h.state_mut().ui.plugin_start.clicks_stale = ran;
        let mut input = egui::RawInput { events: vec![button(false)], ..Default::default() };
        h.state_mut().drop_stale_clicks(&mut input);
        for event in input.events {
            h.event(event);
        }
        h.step();
        assert!(!h.ctx.input(|i| i.pointer.any_down()), "the button is up again");
        assert!(!ran, "it waited for the release");
        assert!(h.state().session.map().layer_by_name("Rivers").is_some(), "the release's own click comes after `logic`");
        h.step();
        assert!(h.state().session.map().layer_by_name("Streams").is_some());
        plugins::unload("ui-held");
    }

    /// A window that loses focus with a button down may never hear the release, and egui keeps the
    /// button down: the command doesn't wait for it.
    #[test]
    fn a_command_does_not_wait_for_a_button_once_the_window_has_lost_focus() {
        let mut h = launch("ui-left");
        let at = pos2(700.0, 400.0);
        h.event(Event::PointerMoved(at));
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        h.step();
        h.state_mut().run_by_user("plugin:ui-left/f", rename("Rivers", "Streams")).unwrap();
        for _ in 0..4 {
            h.step();
        }
        assert!(h.state().session.map().layer_by_name("Rivers").is_some(), "it waits while the window has focus");
        h.input_mut().focused = false;
        h.event(Event::WindowFocused(false));
        h.step();
        assert!(h.ctx.input(|i| i.pointer.any_down()), "egui keeps the button down");
        assert!(h.state().session.map().layer_by_name("Streams").is_some());
        plugins::unload("ui-left");
    }

    /// The release of a button held through a run, in a window that lost focus, reaches egui, which
    /// would otherwise keep the button down until the next click. With no button down, a long
    /// run's clicks are dropped.
    #[test]
    fn a_release_after_a_run_begun_with_a_button_down_is_kept() {
        let mut h = launch("ui-late");
        let id = "plugin:ui-late/f";
        let at = pos2(700.0, 400.0);
        let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        h.event(Event::PointerMoved(at));
        h.event(button(true));
        h.step();
        h.state_mut().run_by_user(id, rename("Rivers", "Streams")).unwrap();
        h.input_mut().focused = false;
        h.event(Event::WindowFocused(false));
        for _ in 0..4 {
            h.step();
        }
        assert!(h.state().session.map().layer_by_name("Streams").is_some());
        let mut input = egui::RawInput { events: vec![button(false)], ..Default::default() };
        h.state_mut().drop_stale_clicks(&mut input);
        for event in input.events {
            h.event(event);
        }
        h.step();
        assert!(!h.ctx.input(|i| i.pointer.any_down()), "the button is up again");
        h.state_mut().run_by_user(id, rename("Streams", "Brooks")).unwrap();
        for _ in 0..4 {
            h.step();
        }
        assert!(h.state().session.map().layer_by_name("Brooks").is_some());
        assert!(h.state().ui.plugin_start.clicks_stale);
        plugins::unload("ui-late");
    }

    /// A command run again when its download lands holds clicks as a first run does; the frames
    /// before it, with nothing to run, drop none. With a button down, none either: its release has
    /// to reach egui.
    #[test]
    fn clicks_held_for_a_command_run_again_are_dropped() {
        #[cfg(not(target_arch = "wasm32"))]
        if crate::isolate_account_test("pluginstart::tests::clicks_held_for_a_command_run_again_are_dropped") {
            return;
        }
        let mut h = launch("ui-again");
        let pkg = plugins::Package::from_zip(&plugins::testing::package("ui-again-net", &["edit", "network"])).unwrap();
        plugins::load(pkg, "test").unwrap();
        let at = pos2(700.0, 400.0);
        let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        h.event(Event::PointerMoved(at));
        for held in [false, true] {
            let url = format!("https://x.org/{held}.csv");
            let params = json!({"op": "layer.addUrl", "params": {"url": url}});
            h.state_mut().run("plugin:ui-again-net/f", params).unwrap();
            // Taken before a frame would: it would start the download.
            let taken = h.state_mut().session.take_url_requests();
            assert_eq!(taken.len(), 1);
            let id = h.state_mut().session.download_started_for(&taken[0]).unwrap();
            h.step();
            assert!(!h.state().ui.plugin_start.clicks_stale, "nothing ran");
            assert!(h.state().session.plugin_retries_waiting());
            if held {
                h.event(button(true));
                h.step();
            }
            let landed = crate::serviceui::Landed { id, url, params: taken[0].params().clone(), origin: None };
            h.state_mut().add_landed(landed, b"name,lon,lat\nA,10,50\n".to_vec());
            h.step();
            assert!(!h.state().session.plugin_retries_waiting(), "it ran again");
            assert_eq!(h.state().ui.plugin_start.clicks_stale, !held);
            h.state_mut().ui.plugin_start.clicks_stale = false;
        }
        plugins::unload("ui-again-net");
        plugins::unload("ui-again");
    }

    /// A command that adds data by address answers once its download lands, run again: an answer
    /// asking for its panel then opens nothing (the run may not be the user's), and says so.
    #[test]
    fn a_command_run_again_asking_for_its_panel_says_it_did_not_open() {
        #[cfg(not(target_arch = "wasm32"))]
        if crate::isolate_account_test("pluginstart::tests::a_command_run_again_asking_for_its_panel_says_it_did_not_open") {
            return;
        }
        let mut h = launch("ui-again-open-host");
        let id = "ui-again-open";
        let url = "https://x.org/open.csv";
        let mut m: Value = serde_json::from_str(&plugins::testing::panel_manifest(id)).unwrap();
        m["permissions"] = json!(["edit", "network"]);
        m["commands"].as_array_mut().unwrap().push(json!({"id": "u", "label": "Show Panel"}));
        let module = plugins::testing::wasm_calling_then_answering(
            &json!({"op": "layer.addUrl", "params": {"url": url}}),
            &json!({"panel": {"open": true}}),
        );
        let zip = plugins::testing::zip_of(&[("plugin.json", m.to_string().as_bytes()), ("plugin.wasm", &module)]);
        plugins::load(plugins::Package::from_zip(&zip).unwrap(), "test").unwrap();
        let first = h.state_mut().run(&plugins::command_id(id, "u"), json!({})).unwrap();
        assert_eq!(first["pending"], true, "{first}");
        // Taken before a frame would: it would start the download.
        let taken = h.state_mut().session.take_url_requests();
        let [request] = taken.as_slice() else { panic!("one download asked for: {}", taken.len()) };
        let download = h.state_mut().session.download_started_for(request).unwrap();
        h.step();
        let mark = h.state().session.notice_mark();
        let landed = crate::serviceui::Landed { id: download, url: url.into(), params: request.params().clone(), origin: None };
        h.state_mut().add_landed(landed, b"name,lon,lat\nA,10,50\n".to_vec());
        h.step();
        assert!(!h.state().session.plugin_retries_waiting(), "it ran again");
        let said: Vec<String> = h.state().session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        let text = "Test ui-again-open asked to show its panel, but a panel opens only for a command that answers at once, not after waiting for the web: open it from its ribbon button.";
        assert_eq!(said.iter().filter(|t| t.as_str() == text).count(), 1, "{said:?}");
        assert_ne!(h.state().ui.right, Some(crate::RightPane::Plugin), "nothing opened");
        plugins::unload(id);
        plugins::unload("ui-again-open-host");
    }

    /// The frame that runs a command drops the clicks held for it in the next one, which has to
    /// come whatever the user does. It does with no other command waiting: `frame_drawn` asked for
    /// the frame that runs it, and egui answers such a request with one frame more.
    #[test]
    fn egui_gives_a_frame_after_the_one_a_repaint_was_asked_for() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let asked = std::sync::Arc::new(AtomicU32::new(0));
        let ctx = egui::Context::default();
        let count = asked.clone();
        ctx.set_request_repaint_callback(move |info| {
            if info.delay.is_zero() {
                count.fetch_add(1, Ordering::Relaxed);
            }
        });
        let frame = |ctx: &egui::Context, ask: bool| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                if ask {
                    ui.ctx().request_repaint();
                }
            });
            output.textures_delta.clear();
        };
        for _ in 0..4 {
            frame(&ctx, false);
        }
        assert!(!ctx.has_requested_repaint(), "settled");
        frame(&ctx, true);
        asked.store(0, Ordering::Relaxed);
        frame(&ctx, false);
        assert_eq!(asked.load(Ordering::Relaxed), 1, "the frame that runs the command asks for the next");
        asked.store(0, Ordering::Relaxed);
        frame(&ctx, false);
        assert_eq!(asked.load(Ordering::Relaxed), 0, "and that one for no more");
    }

    /// A project replacing this one takes the commands waiting in it, which name its layers, and
    /// says so; with none waiting, it says nothing.
    #[test]
    fn a_new_project_drops_the_commands_waiting_and_says_so() {
        let mut h = launch("ui-gone");
        let id = "plugin:ui-gone/f";
        let said = |h: &egui_kittest::Harness<'static, RustGisApp>, mark| {
            h.state().session.notices_since(mark).iter().filter(|n| n.text.contains("Not run") && n.text.contains("ui-gone")).count()
        };
        let mark = h.state().session.notice_mark();
        h.state_mut().run_by_user("project.sample", json!({})).unwrap();
        h.run();
        assert_eq!(said(&h, mark), 0, "none waiting");
        h.state_mut().run_by_user(id, rename("Rivers", "Streams")).unwrap();
        h.state_mut().run_by_user("project.sample", json!({})).unwrap();
        h.run();
        assert!(h.state().session.map().layer_by_name("Rivers").is_some(), "the new project's namesake is left alone");
        assert_eq!(said(&h, mark), 1);
        assert!(running(h.state()).is_none());
        // Asked for in the new project, it runs there.
        h.state_mut().run_by_user(id, rename("Rivers", "Streams")).unwrap();
        h.run();
        assert!(h.state().session.map().layer_by_name("Streams").is_some());
        assert_eq!(said(&h, mark), 1);
        plugins::unload("ui-gone");
    }
}
