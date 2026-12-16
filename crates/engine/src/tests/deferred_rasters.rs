//! A window shows an opened project before its rasters are read from their files: they are read
//! on a thread of their own and land as the window draws its frames, with the status row's Cancel
//! (#4383). The command line and Python still wait for them.

use super::*;
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

/// A directory of its own for one test's files, removed when it goes, whether the test passed.
struct Dir(std::path::PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir(name: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("rustgis-4383-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

fn dem() -> Raster {
    let gt = GeoTransform { origin_x: 600_000.0, origin_y: 7_750_000.0, pixel_width: 30.0, pixel_height: -30.0 };
    let z = (0..30).map(|i| 800.0 + (i % 6) as f32 * 12.0).collect();
    Raster::new("dem", 6, 5, vec![z], gt, Crs::from_epsg(32606).unwrap(), Some(-9999.0), ColorHint::Gray, "Float32").unwrap()
}

/// A project of one raster layer read from `dem.tif` beside it, saved in `dir`.
fn saved_project(dir: &Dir) -> (std::path::PathBuf, std::path::PathBuf) {
    saved_project_of(dir, &dem())
}

/// A project of one raster layer, `raster`, read from `dem.tif` beside it, saved in `dir`.
fn saved_project_of(dir: &Dir, raster: &Raster) -> (std::path::PathBuf, std::path::PathBuf) {
    let tif = dir.0.join("dem.tif");
    std::fs::write(&tif, geotiff::write(raster, 0).unwrap()).unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": tif})).unwrap();
    let path = dir.0.join("project.rgis");
    s.run("project.save", &json!({"path": path})).unwrap();
    (path, tif)
}

/// A session as the desktop's window is: it doesn't wait for reads that land as it draws.
fn window() -> Session {
    let mut s = Session::new(Project::default());
    s.in_place_wait = false;
    s
}

fn raster(s: &Session) -> &rustgis_map::raster::RasterLayer {
    s.map().layers.iter().find_map(|l| l.raster.as_ref()).unwrap()
}

/// Draws frames as the window does ([`Session::notice_landed_rasters`]), until no raster is
/// being read: without the map being drawn.
fn frames_until_landed(s: &mut Session) {
    let deadline = web_time::Instant::now() + std::time::Duration::from_secs(30);
    while raster(s).is_reading() {
        assert!(web_time::Instant::now() < deadline, "the raster never landed");
        s.notice_landed_rasters();
        std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: a frame of the window, 10 ms on
    }
    s.notice_landed_rasters();
}

fn failures(s: &Session) -> Vec<String> {
    s.notices.iter().filter(|n| n.error && n.text.contains("couldn't be read")).map(|n| n.text.to_string()).collect()
}

/// Holds the raster read's thread at its first look at Cancel until the test releases it, so the
/// test sees the read under way. Every raster read thread that looks meanwhile waits too: another
/// read waiting its turn looks at the holder's Cancel (`ReadTurn::take`), and all are named alike.
/// Other threads (a header probe's) pass.
struct Hold(Mutex<Held>);

/// What releases the held read, and whether it has been.
struct Held {
    release: Receiver<()>,
    let_go: bool,
}

impl Hold {
    fn new() -> (Arc<Hold>, Sender<()>) {
        let (release, held) = channel();
        (Arc::new(Hold(Mutex::new(Held { release: held, let_go: false }))), release)
    }
}

impl rustgis_data::progress::Probe for Hold {
    fn cancelled(&self) -> bool {
        if std::thread::current().name() != Some("Raster read") {
            return false;
        }
        // Kept locked through the wait, so a second look waits for the first's release.
        let mut held = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if std::mem::replace(&mut held.let_go, true) {
            return false;
        }
        // test-wait: the test releases the read once it has looked at it under way.
        held.release.recv_timeout(std::time::Duration::from_secs(30)).is_err()
    }
    fn begin(&self, _: u64) {}
    fn advance(&self, _: u64) {}
}

/// Every raster read thread that looks at a held read's Cancel waits until it is let go, not only
/// the first: another test's read, waiting its turn, looks at the holder's Cancel too
/// (`ReadTurn::take`), and must not let the held read through early.
#[test]
fn a_held_read_holds_every_read_thread_until_it_is_let_go() {
    use rustgis_data::progress::Probe as _;
    let (hold, release) = Hold::new();
    let (done, finished) = channel();
    let threads: Vec<_> = (0..2)
        .map(|_| {
            let (hold, done) = (hold.clone(), done.clone());
            std::thread::Builder::new().name("Raster read".into()).spawn(move || done.send(hold.cancelled()).unwrap()).unwrap()
        })
        .collect();
    // test-wait: neither thread may pass before the release; a quarter second shows one that does.
    let early = finished.recv_timeout(std::time::Duration::from_millis(250));
    release.send(()).unwrap();
    for t in threads {
        t.join().unwrap();
    }
    assert!(early.is_err(), "a read thread passed the hold before it was let go");
    let passed: Vec<bool> = finished.try_iter().collect();
    assert_eq!(passed, [false, false], "once let go, neither read is cancelled");
}

/// Opens `path` in `s` with its raster reads held until `release` is sent.
fn open_held(s: &mut Session, path: &std::path::Path) -> Sender<()> {
    let (hold, release) = Hold::new();
    let installed = rustgis_data::progress::install(Some(hold));
    s.run("project.open", &json!({"path": path})).unwrap();
    drop(installed);
    release
}

#[test]
fn a_window_shows_the_project_before_its_rasters_land() {
    let dir = dir("lands");
    let (path, _) = saved_project(&dir);
    let mut s = window();
    let release = open_held(&mut s, &path);
    // The project is in, its raster still being read: said to be loading, with Cancel.
    let rl = raster(&s);
    assert!(rl.data.is_none() && rl.is_reading() && rl.loading() && rl.overview_reading());
    assert!(rl.overview_progress().is_some(), "the status row offers Cancel");
    let pending = crate::cmd::raster::pixels_of(Some(rl), "dem", String::new).unwrap_err();
    assert!(pending.contains(crate::cmd::raster::OVERVIEW_PENDING), "{pending}");
    release.send(()).unwrap();
    frames_until_landed(&mut s);
    let rl = raster(&s);
    let d = rl.data.as_ref().unwrap();
    assert_eq!((d.width, d.height), (6, 5));
    assert!(rl.error.is_none() && rl.overview_progress().is_none() && !rl.loading());
    // Kept drawn from the frame cache once it has landed, as a raster read on the window is.
    assert!(rl.look().is_some());
    assert!(failures(&s).is_empty(), "{:?}", failures(&s));
}

#[test]
fn a_cancelled_raster_read_is_said_and_reload_data_reads_it() {
    let dir = dir("cancel");
    let (path, _) = saved_project(&dir);
    let mut s = window();
    let release = open_held(&mut s, &path);
    raster(&s).cancel_overview();
    release.send(()).unwrap();
    frames_until_landed(&mut s);
    let rl = raster(&s);
    assert!(rl.data.is_none() && rl.error.as_deref().is_some_and(|e| e.contains("cancelled")), "{:?}", rl.error);
    // Said once, as a file read whole rather than read in place.
    s.notice_landed_rasters();
    let said = failures(&s);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("couldn't be read: ") && !said[0].contains("in place"), "{}", said[0]);
    s.run("layer.reloadData", &json!({"layer": s.map().layers[0].id})).unwrap();
    frames_until_landed(&mut s);
    assert!(raster(&s).data.is_some(), "{:?}", raster(&s).error);
}

/// Zoom To Layer on a raster still being read says so, not that the layer has no features: it has
/// no extent until it lands (CodeRabbit on #4624).
#[test]
fn zoom_to_a_raster_still_being_read_says_it_is_loading() {
    let dir = dir("zoom-loading");
    let (path, _) = saved_project(&dir);
    let mut s = window();
    let release = open_held(&mut s, &path);
    let id = s.map().layers[0].id;
    let refused = s.run("layer.zoomTo", &json!({"layer": id})).unwrap_err();
    release.send(()).unwrap();
    frames_until_landed(&mut s);
    assert!(refused.contains("still being read"), "{refused}");
    s.run("layer.zoomTo", &json!({"layer": id})).unwrap();
}

/// Zoom To Layer on a loaded vector and a raster still being read says the raster is loading,
/// rather than framing the vector alone as though it were both, and leaves the view as it was
/// (CodeRabbit and Mavrick-F on #4624). The vector alone zooms meanwhile; once the raster has
/// landed, both are zoomed to.
#[test]
fn zoom_to_a_vector_and_a_raster_still_being_read_says_it_is_loading() {
    let dir = dir("zoom-mixed");
    let tif = dir.0.join("dem.tif");
    std::fs::write(&tif, geotiff::write(&dem(), 0).unwrap()).unwrap();
    let line = dir.0.join("trail.geojson");
    let trail = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"LineString","coordinates":[[-149.9,61.2],[-149.8,61.3]]}}]}"#;
    std::fs::write(&line, trail).unwrap();
    let mut saved = Session::new(Project::default());
    saved.run("layer.addData", &json!({"path": tif})).unwrap();
    saved.run("layer.addData", &json!({"path": line})).unwrap();
    let path = dir.0.join("project.rgis");
    saved.run("project.save", &json!({"path": path})).unwrap();
    let mut s = window();
    let release = open_held(&mut s, &path);
    let ids: Vec<u32> = s.map().layers.iter().map(|l| l.id).collect();
    assert_eq!(ids.len(), 2, "the project holds the raster and the line");
    let vector = s.map().layers.iter().find(|l| l.raster.is_none()).map(|l| l.id).unwrap();
    let opened = s.map().camera;
    let alone = s.run("layer.zoomTo", &json!({"layer": vector}));
    let on_vector = s.map().camera;
    let refused = s.run("layer.zoomTo", &json!({"layer": ids}));
    let after_refusal = s.map().camera;
    release.send(()).unwrap();
    frames_until_landed(&mut s);
    alone.unwrap();
    assert_ne!(on_vector, opened, "the vector alone was zoomed to while the raster loads");
    let refused = refused.unwrap_err();
    assert!(refused.contains("still being read"), "{refused}");
    assert_eq!(after_refusal, on_vector, "a refused zoom moved the view");
    s.run("layer.zoomTo", &json!({"layer": ids})).unwrap();
    assert_ne!(s.map().camera, on_vector, "both layers were zoomed to once the raster landed");
}

/// Export Raster run on the window's thread (a script step, the Assistant, the phone's own Export)
/// on a raster still being read refuses at once, naming it, rather than holding the window until
/// the read lands; once it has, the export writes (fresh Claude review of #4624).
#[test]
fn export_raster_on_the_window_thread_refuses_a_raster_still_being_read() {
    let dir = dir("export-window");
    let (path, _) = saved_project(&dir);
    let out = dir.0.join("out.tif");
    let mut s = window();
    s.on_window_thread = true;
    let release = open_held(&mut s, &path);
    let started = web_time::Instant::now();
    let refused = s.run("share.exportRaster", &json!({"path": out}));
    let took = started.elapsed();
    // An export that waited outlasted the hold, which gave the read up: nothing left to release.
    let _ = release.send(());
    frames_until_landed(&mut s);
    let refused = refused.unwrap_err();
    assert!(refused.contains("still being read") && refused.contains("dem"), "{refused}");
    assert!(took < std::time::Duration::from_secs(10), "the export waited {took:?} on the window");
    assert!(!out.exists(), "a refused export wrote its file");
    s.run("share.exportRaster", &json!({"path": out})).unwrap();
    assert!(out.exists());
}

/// A raster whose read off the window was cancelled stays unread when a later command repairs the
/// project around what it adds (a layer file, an imported map): it isn't read again on the window,
/// waited for, past the user's Cancel. Reload Data reads it (independent review of #4624).
#[test]
fn a_cancelled_raster_read_is_not_read_again_by_a_layer_file_added_later() {
    let dir = dir("cancel-then-add");
    let (path, _) = saved_project(&dir);
    let mut s = window();
    let release = open_held(&mut s, &path);
    let id = s.map().layers[0].id;
    raster(&s).cancel_overview();
    release.send(()).unwrap();
    frames_until_landed(&mut s);
    let mut copy = s.map().layers[0].clone();
    copy.name = "dem copy".into();
    let file = String::from_utf8(crate::project::layer_file_bytes(&copy).unwrap()).unwrap();
    s.run("layer.addLayerFile", &json!({"text": file})).unwrap();
    let rl = s.map().layer(id).and_then(|l| l.raster.as_ref()).unwrap();
    assert!(rl.data.is_none(), "the cancelled raster was read again, on the window, by a layer file added later");
    assert!(rl.error.as_deref().is_some_and(|e| e.contains("cancelled")), "{:?}", rl.error);
}

#[test]
fn a_project_opened_again_while_its_rasters_are_read_takes_only_its_own() {
    let dir = dir("replaced");
    let (path, _) = saved_project(&dir);
    // Another project, whose raster is another size: the first's landing in it would show.
    let other_dir = self::dir("replacing");
    let gt = GeoTransform { origin_x: 600_000.0, origin_y: 7_750_000.0, pixel_width: 30.0, pixel_height: -30.0 };
    let other =
        Raster::new("dem", 4, 3, vec![vec![5.0; 12]], gt, Crs::from_epsg(32606).unwrap(), None, ColorHint::Gray, "Float32").unwrap();
    let (other_path, _) = saved_project_of(&other_dir, &other);
    let mut s = window();
    let first = open_held(&mut s, &path);
    // Another opened while the first project's raster is still being read.
    assert!(raster(&s).is_reading() && raster(&s).data.is_none());
    s.run("project.open", &json!({"path": other_path})).unwrap();
    // The first project's read, let go now its layer is gone, lands nowhere. Its thread may not
    // have reached its first look at Cancel before the second open cancelled it, and then ended
    // without waiting to be let go: nothing is held then.
    let _ = first.send(());
    frames_until_landed(&mut s);
    let d = raster(&s).data.as_ref().unwrap_or_else(|| panic!("{:?}", raster(&s).error));
    assert_eq!((d.width, d.height), (4, 3), "the replacing project's raster is its own");
    assert_eq!(s.map().layers.len(), 1);
    assert!(failures(&s).is_empty(), "{:?}", failures(&s));
}

#[test]
fn the_command_line_still_waits_for_rasters() {
    let dir = dir("waits");
    let (path, tif) = saved_project(&dir);
    let mut s = Session::new(Project::default());
    s.run("project.open", &json!({"path": path})).unwrap();
    let rl = raster(&s);
    assert!(rl.data.is_some() && !rl.is_reading());
    // A read waited for gives its pixels at once, and its failure to its caller, not a notice.
    let mut rl = rl.clone();
    rl.reload().unwrap();
    assert!(rl.data.is_some() && !rl.is_reading());
    std::fs::remove_file(&tif).unwrap();
    let mut s = Session::new(Project::default());
    s.run("project.open", &json!({"path": path})).unwrap();
    s.notice_landed_rasters();
    assert!(raster(&s).error.is_some());
    assert!(failures(&s).is_empty(), "{:?}", failures(&s));
}

#[test]
fn rasters_the_project_holds_are_in_as_it_opens() {
    use base64::Engine;
    let mut held = Session::new(Project::default());
    let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write(&dem(), 0).unwrap());
    held.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": data})).unwrap();
    assert!(raster(&held).embedded.is_some());
    let text = serde_json::to_string(&held.project).unwrap();
    let mut s = window();
    s.run("project.openText", &json!({"text": text})).unwrap();
    let rl = raster(&s);
    assert!(rl.data.is_some() && !rl.is_reading(), "{:?}", rl.error);
}

#[test]
fn a_raster_file_gone_since_the_project_was_saved_is_said_once() {
    let dir = dir("gone");
    let (path, tif) = saved_project(&dir);
    std::fs::remove_file(&tif).unwrap();
    let mut s = window();
    s.run("project.open", &json!({"path": path})).unwrap();
    frames_until_landed(&mut s);
    s.notice_landed_rasters();
    let said = failures(&s);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("dem: couldn't be read: "), "{}", said[0]);
}

/// A script whose first line opens a project and whose next reads its raster: no frame lands the
/// raster between its lines, so the open reads it, waited for, as before #4383.
#[test]
fn a_script_that_opens_a_project_has_its_rasters_for_its_next_line() {
    let dir = dir("script");
    let (path, _) = saved_project(&dir);
    let mut s = window();
    let script = format!("project.open {}\nraster.symbology {}", json!({"path": path}), json!({"type": "shadedRelief"}));
    s.run("script.run", &json!({"script": script})).unwrap();
    let rl = raster(&s);
    assert!(rl.data.is_some() && !rl.is_reading(), "{:?}", rl.error);
}

#[test]
fn a_script_open_reports_a_missing_raster_before_the_next_frame() {
    let dir = dir("script-missing-raster");
    let (path, tif) = saved_project(&dir);
    std::fs::remove_file(tif).unwrap();
    let mut s = window();
    let script = format!("project.open {}", json!({"path": path}));
    s.run("script.run", &json!({"script": script})).unwrap();
    let warnings: Vec<_> = s
        .diagnostics
        .records()
        .into_iter()
        .filter(|record| {
            record.severity == rustgis_data::diagnostics::Severity::Warning && record.message.contains("1 raster layer could not be read")
        })
        .collect();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].message.contains("dem"), "{warnings:?}");
    assert_eq!(warnings[0].loss, Some(rustgis_data::loss::LossCode::DroppedUnreadableLayer));
}

/// A script's open reads a block's DEM with the project and its other rasters after: both missing
/// make one counted notice, not one for each phase (CodeRabbit on #4782).
#[test]
fn a_script_open_counts_rasters_missing_in_both_phases_once() {
    use base64::Engine;
    let dir = dir("script-missing-both");
    let block_tif = dir.0.join("terrain.tif");
    std::fs::write(&block_tif, base64::engine::general_purpose::STANDARD.decode(super::dem_b64()).unwrap()).unwrap();
    let plain_tif = dir.0.join("dem.tif");
    std::fs::write(&plain_tif, geotiff::write(&dem(), 0).unwrap()).unwrap();
    let mut saver = Session::new(Project::default());
    saver.run("layer.addData", &json!({"path": block_tif})).unwrap();
    let block = saver.map().layers.iter().find(|l| l.is_raster()).map(|l| l.name.clone()).unwrap();
    saver.run("layer.addData", &json!({"path": plain_tif})).unwrap();
    let inside = [1_114_000.0, 5_622_000.0, 1_116_000.0, 5_625_000.0];
    saver.run("map.terrain", &json!({"layer": block, "block": {"extent": inside}})).unwrap();
    let path = dir.0.join("project.rgis");
    saver.run("project.save", &json!({"path": path})).unwrap();
    std::fs::remove_file(block_tif).unwrap();
    std::fs::remove_file(plain_tif).unwrap();
    let mut s = window();
    let script = format!("project.open {}", json!({"path": path}));
    s.run("script.run", &json!({"script": script})).unwrap();
    let said: Vec<_> = s.diagnostics.records().into_iter().filter(|record| record.message.contains("could not be read")).collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].message.contains("2 raster layers could not be read"), "{said:?}");
    assert_eq!(said[0].loss, Some(rustgis_data::loss::LossCode::DroppedUnreadableLayer));
}

/// The session log's entry for an open whose rasters are read after the project shows names each
/// raster file and says it isn't listed, rather than leaving it out (CodeRabbit on #4624).
#[test]
fn the_session_log_says_a_raster_read_after_the_open_is_not_listed() {
    let dir = dir("log");
    let (path, _) = saved_project(&dir);
    let mut s = window();
    assert!(s.log.on());
    let release = open_held(&mut s, &path);
    release.send(()).unwrap();
    frames_until_landed(&mut s);
    let open = s.log.entries().filter(|e| e.command == "project.open").last().unwrap();
    // The log may shorten the folder (`Session::redacted`): the project's one raster is `dem.tif`.
    let named = open.inputs.iter().find(|i| i.path.ends_with("dem.tif"));
    assert!(named.is_some_and(|i| i.incomplete.as_deref().is_some_and(|w| w.contains("not listed"))), "{:?}", open.inputs);
}

/// An agent's calls (the Assistant's, an MCP client's) come one by one, with no frame between
/// them: an agent that opens a project has its rasters for its next call, as before #4383.
#[test]
fn an_agent_that_opens_a_project_has_its_rasters_for_its_next_call() {
    use crate::policy::{Call, Effects, Revocation, Scope};
    struct Live;
    impl Revocation for Live {
        fn allows(&self, _: Effects) -> bool {
            true
        }
    }
    let dir = dir("agent");
    let (path, _) = saved_project(&dir);
    let mut s = window();
    let scope = Scope::assistant(4383, Arc::new(Live));
    // Opening a project asks the user first; approved, it runs in the agent's scope.
    let open = Call::command("project.open", json!({"path": path}));
    let crate::policy::Outcome::NeedsApproval(asked) = s.review(&scope, &open) else { panic!("opening a project asks the user") };
    s.run_permitted(scope.clone(), asked.allow(), &open).unwrap();
    s.run_scoped(scope, &Call::command("raster.symbology", json!({"type": "shadedRelief"}))).unwrap();
    let rl = raster(&s);
    assert!(rl.data.is_some() && !rl.is_reading(), "{:?}", rl.error);
}

/// Exports `path`'s map, 64 by 48, from the command line, which reads its rasters as it opens,
/// and from a window whose files are held as it opens and let go only once something waits for
/// them: the export, as it waits. Gives both images.
fn exported_while_read_and_after(dir: &Dir, path: &std::path::Path) -> (Vec<u8>, Vec<u8>) {
    let params = |name: &str| json!({"path": dir.0.join(name), "width": 64, "height": 48});
    let mut line = Session::new(Project::default());
    line.run("project.open", &json!({"path": path})).unwrap();
    line.run("share.exportMap", &params("line.png")).unwrap();
    let mut s = window();
    exported_as_reads_are_let_go(&mut s, path, &params("window.png")).unwrap();
    (std::fs::read(dir.0.join("window.png")).unwrap(), std::fs::read(dir.0.join("line.png")).unwrap())
}

/// Opens `path` in the window `s` with its files held as it opens, and exports its map with
/// `params`, letting the files go only once something waits for them: the export, as it waits.
fn exported_as_reads_are_let_go(s: &mut Session, path: &std::path::Path, params: &Value) -> Result<Value, String> {
    use std::sync::atomic::{AtomicBool, Ordering};
    let held = crate::map::raster::hold_whole_reads();
    s.run("project.open", &json!({"path": path})).unwrap();
    assert!(raster(s).is_reading());
    // This export's own wait, by its file: other tests' waits don't let it go early.
    let file = raster(s).path.clone().unwrap_or_default();
    let finished = Arc::new(AtomicBool::new(false));
    // Lets the files go after a minute even so, and says so: an export that waits without saying
    // it waits fails here rather than holding the test run.
    let watcher = {
        let finished = finished.clone();
        std::thread::Builder::new()
            .spawn(move || {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
                while !crate::map::raster::read_waited_for(&file) && !finished.load(Ordering::Relaxed) {
                    if std::time::Instant::now() >= deadline {
                        drop(held);
                        return true;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: the export reaching its wait
                }
                drop(held);
                false
            })
            .unwrap()
    };
    let exported = s.run("share.exportMap", params);
    finished.store(true, Ordering::Relaxed);
    let gave_up = watcher.join().unwrap();
    assert!(!gave_up, "the export waited for its file without saying so, so its read was let go only after a minute");
    exported
}

/// A project of the DEM as its terrain, hidden as a terrain's DEM usually is, the map pitched, and
/// the same file shown as an image draped on it when `image`.
fn saved_terrain_project(dir: &Dir, image: bool) -> std::path::PathBuf {
    let tif = dir.0.join("dem.tif");
    std::fs::write(&tif, geotiff::write(&dem(), 0).unwrap()).unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": tif})).unwrap();
    s.run("map.terrain", &json!({"layer": "dem"})).unwrap();
    s.run("layer.visibility", &json!({"layer": "dem", "visible": false})).unwrap();
    if image {
        s.run("layer.addData", &json!({"path": tif})).unwrap();
        s.run("layer.zoomTo", &json!({"layer": "dem"})).unwrap();
    }
    s.run("map.setPitch", &json!({"pitch": 45})).unwrap();
    let path = dir.0.join("project.rgis");
    s.run("project.save", &json!({"path": path})).unwrap();
    path
}

/// An export of a map whose raster is still being read waits for it, as for one read in place,
/// and draws it as the command line does.
#[test]
fn an_export_waits_for_a_raster_still_being_read() {
    let dir = dir("export");
    let (path, _) = saved_project(&dir);
    let (window, line) = exported_while_read_and_after(&dir, &path);
    assert!(window == line, "the window's export drew the raster as the command line's does");
}

/// The terrain's DEM is hidden and still being read: the export waits for it rather than drawing
/// the map flat without a word.
#[test]
fn an_export_waits_for_a_hidden_terrain_dem_still_being_read() {
    let dir = dir("terrain");
    let path = saved_terrain_project(&dir, true);
    let (window, line) = exported_while_read_and_after(&dir, &path);
    assert!(window == line, "the window's export drew the terrain as the command line's does");
}

/// Drawn where it may not wait (the interface's thread), an export of a map whose hidden terrain
/// DEM is still being read says so and isn't written, rather than being drawn flat without a word.
#[test]
fn an_export_that_may_not_wait_says_its_terrain_dem_is_still_being_read() {
    let dir = dir("nowait");
    let path = saved_terrain_project(&dir, false);
    let mut s = window();
    let release = open_held(&mut s, &path);
    crate::render::on_the_interface_thread();
    let out = dir.0.join("map.png");
    let refused = s.run("share.exportMap", &json!({"path": out, "width": 64, "height": 48}));
    let _ = release.send(());
    let error = refused.unwrap_err();
    assert!(error.contains("dem: ") && !out.exists(), "{error}");
}

/// A raster whose read failed (its file gone) is drawn as on the command line, without it: the
/// map is still exported, from the window as from the command line.
#[test]
fn a_map_whose_raster_could_not_be_read_still_exports() {
    let dir = dir("gone-export");
    let (path, tif) = saved_project(&dir);
    std::fs::remove_file(&tif).unwrap();
    let mut line = Session::new(Project::default());
    line.run("project.open", &json!({"path": path})).unwrap();
    line.run("share.exportMap", &json!({"path": dir.0.join("line.png"), "width": 64, "height": 48})).unwrap();
    let mut s = window();
    s.run("project.open", &json!({"path": path})).unwrap();
    frames_until_landed(&mut s);
    assert!(raster(&s).error.is_some());
    s.run("share.exportMap", &json!({"path": dir.0.join("window.png"), "width": 64, "height": 48})).unwrap();
}

/// A raster whose read fails (its file gone) while an export waits for it is drawn as one whose
/// read failed before the export: without it, the map still exported and the failure said once.
#[test]
fn a_raster_whose_read_fails_as_an_export_waits_for_it_still_exports() {
    let dir = dir("gone-waited");
    let (path, tif) = saved_project(&dir);
    std::fs::remove_file(&tif).unwrap();
    let mut s = window();
    let out = dir.0.join("window.png");
    let exported = exported_as_reads_are_let_go(&mut s, &path, &json!({"path": out, "width": 64, "height": 48}));
    exported.unwrap_or_else(|e| panic!("a read that failed as the export waited refused the export: {e}"));
    assert!(out.exists() && raster(&s).error.is_some(), "{:?}", raster(&s).error);
    s.notice_landed_rasters();
    let said = failures(&s);
    assert_eq!(said.len(), 1, "{said:?}");
}

/// A terrain DEM whose read fails as an export waits for it refuses the export, as one that
/// failed before it does: the map isn't drawn flat without a word.
#[test]
fn a_terrain_dem_whose_read_fails_as_an_export_waits_for_it_refuses_the_export() {
    let dir = dir("gone-terrain");
    let path = saved_terrain_project(&dir, false);
    std::fs::remove_file(dir.0.join("dem.tif")).unwrap();
    let mut s = window();
    let out = dir.0.join("window.png");
    let error = exported_as_reads_are_let_go(&mut s, &path, &json!({"path": out, "width": 64, "height": 48})).unwrap_err();
    assert!(error.contains("dem: ") && !out.exists(), "{error}");
}

/// A large tiled GeoTIFF is read in place as its project opens, waited for, as before #4383: only
/// a waited read falls back to reading the file whole when its in-place read fails, so the layer
/// has its pixels rather than an error (CodeRabbit on #4624). The in-place reader is the whole
/// process's: this test's fails its own file alone, hands any other to the one `Session::new`
/// installs, and is set again should another test's session have put that one back first.
#[test]
fn a_tiled_file_whose_in_place_read_fails_is_read_whole_as_its_project_opens() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = dir("tiled-fallback");
    let tif = super::tiled_files::checkerboard(&dir.0);
    // Admitted by the app's probe: past this thread's limit for a file held whole.
    let _held = super::tiled_files::HeldWhole::at(1_000_000);
    let path = dir.0.join("project.rgis");
    let mut saver = Session::new(Project::default());
    saver.run("layer.addData", &json!({"path": tif})).unwrap();
    saver.run("project.save", &json!({"path": path})).unwrap();
    let own = dir.0.to_string_lossy().into_owned();
    for _ in 0..100 {
        let mut s = window();
        let asked = Arc::new(AtomicBool::new(false));
        let (seen, own) = (asked.clone(), own.clone());
        rustgis_map::raster::set_in_place_reader(move |address, done| {
            if address.contains(&own) {
                seen.store(true, Ordering::Relaxed);
                done(Err("the in-place reader failed".to_string()));
            } else {
                crate::render::rustgis_tiles::cog::raster::overview(address, done);
            }
        });
        s.run("project.open", &json!({"path": path})).unwrap();
        if !asked.load(Ordering::Relaxed) {
            continue;
        }
        let rl = raster(&s);
        assert!(rl.data.is_some() && !rl.is_reading(), "the tiled file wasn't read whole as its project opened: {:?}", rl.error);
        return;
    }
    panic!("the in-place reader was never asked for the tiled file as its project opened");
}

/// A saved terrain block whose DEM no longer covers it is dropped as its project opens, said, as
/// before #4383: not later as an edit when the DEM lands, which left an Undo step and the project
/// changed (CodeRabbit on #4624).
#[test]
fn a_block_off_its_changed_dem_is_dropped_as_its_project_opens_without_an_edit() {
    use base64::Engine;
    let dir = dir("block-dem");
    let tif = dir.0.join("terrain.tif");
    std::fs::write(&tif, base64::engine::general_purpose::STANDARD.decode(super::dem_b64()).unwrap()).unwrap();
    let mut saver = Session::new(Project::default());
    saver.run("layer.addData", &json!({"path": tif})).unwrap();
    let name = saver.map().layers.iter().find(|l| l.is_raster()).map(|l| l.name.clone()).unwrap();
    // Inside the DEM's corners (10–10.04° E, 45–45.04° N) in Web Mercator.
    let inside = [1_114_000.0, 5_622_000.0, 1_116_000.0, 5_625_000.0];
    saver.run("map.terrain", &json!({"layer": name, "block": {"extent": inside}})).unwrap();
    let path = dir.0.join("project.rgis");
    saver.run("project.save", &json!({"path": path})).unwrap();
    // The DEM written again over Alaska since: the block's box misses it entirely.
    std::fs::write(&tif, geotiff::write(&dem(), 0).unwrap()).unwrap();
    let mut s = window();
    s.run("project.open", &json!({"path": path})).unwrap();
    frames_until_landed(&mut s);
    // The landing check a frame makes once the DEM is in.
    crate::cmd::terrain_blocks::landed(&mut s);
    let terrain = s.map().view.terrain.as_ref().unwrap();
    assert!(terrain.block.is_none(), "the block off its DEM was kept");
    assert!(s.notices.iter().any(|n| n.text.contains("block")), "the block was dropped without a word");
    assert!(!s.can_undo(), "the block was dropped as an edit to undo");
    assert!(!s.dirty(), "the project shows changes it doesn't have");
}

/// A raster the project holds is decoded as the project is read, on the thread that reads it (a
/// window's own open reads it off the window), not left for the window to decode as it lands
/// (CodeRabbit on #4624).
#[test]
fn a_raster_the_project_holds_is_decoded_as_the_project_is_read() {
    use base64::Engine;
    let mut held = Session::new(Project::default());
    let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write(&dem(), 0).unwrap());
    held.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": data})).unwrap();
    assert!(raster(&held).embedded.is_some());
    let text = serde_json::to_string(&held.project).unwrap();
    let s = window();
    let (project, _) = Project::from_json_within(&text, s.file_reach(&json!({})), true).unwrap();
    let rl = project.maps.iter().flat_map(|m| &m.layers).find_map(|l| l.raster.as_ref()).unwrap();
    assert!(rl.data.is_some(), "the raster the project holds was left to decode later: {:?}", rl.error);
}

/// A raster read from its file landing after its project shows is no edit: nothing to undo and
/// the project unchanged (#4383). A guard: it held before this change too.
#[test]
fn a_raster_landing_after_its_project_shows_is_no_edit() {
    let dir = dir("arrival");
    let (path, _) = saved_project(&dir);
    let mut s = window();
    s.run("project.open", &json!({"path": path})).unwrap();
    frames_until_landed(&mut s);
    assert!(raster(&s).data.is_some(), "{:?}", raster(&s).error);
    assert!(!s.can_undo(), "the raster's landing was an edit to undo");
    assert!(!s.dirty(), "the raster's landing changed the project");
}
