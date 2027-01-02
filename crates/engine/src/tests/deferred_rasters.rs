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
    s.notices
        .iter()
        .filter(|n| {
            n.text.contains("couldn't be read") && (n.error || n.loss() == Some(rustgis_data::loss::LossCode::DroppedUnreadableLayer))
        })
        .map(|n| n.text.to_string())
        .collect()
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
    let pending = crate::cmd::raster::pixels_of(Some(rl), "dem", "test fixture", String::new).unwrap_err();
    assert!(pending.contains(crate::cmd::raster::OVERVIEW_PENDING), "{pending}");
    release.send(()).unwrap();
    frames_until_landed(&mut s);
    let rl = raster(&s);
    let d = rl.preview_ok("test fixture").unwrap();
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
    let d = raster(&s).preview_ok("test fixture").unwrap_or_else(|| panic!("{:?}", raster(&s).error));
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

/// Whether `a` and `b` have the same size, bands, place and cell values.
fn same_pixels(a: &Raster, b: &Raster) -> bool {
    (a.width, a.height, a.bands.len(), a.transform, &a.crs) == (b.width, b.height, b.bands.len(), b.transform, &b.crs)
        && (0..a.bands.len()).all(|band| {
            (0..a.height).all(|row| {
                (0..a.width).all(|col| {
                    let (x, y) = (a.value(band, i64::from(col), i64::from(row)), b.value(band, i64::from(col), i64::from(row)));
                    x == y || x.is_some_and(f32::is_nan) && y.is_some_and(f32::is_nan)
                })
            })
        })
}

/// A project of one raster layer the project holds (`dem.tif`'s bytes), saved in `dir`.
fn saved_project_holding(dir: &Dir) -> std::path::PathBuf {
    use base64::Engine;
    let mut held = Session::new(Project::default());
    let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write(&dem(), 0).unwrap());
    held.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": data})).unwrap();
    assert!(raster(&held).embedded.is_some());
    let path = dir.0.join("project.rgis");
    held.run("project.save", &json!({"path": path})).unwrap();
    path
}

/// A raster the project holds is decoded after the project shows, off the window, as a file read
/// whole is (#4383), and lands with the pixels the command line decodes as it opens. Pasted
/// project text takes the same path.
#[test]
fn a_raster_the_project_holds_lands_after_the_project_shows() {
    let dir = dir("held");
    let path = saved_project_holding(&dir);
    let mut cli = Session::new(Project::default());
    cli.run("project.open", &json!({"path": path})).unwrap();
    let waited = raster(&cli).preview_ok("test fixture").cloned().unwrap();
    let mut s = window();
    let release = open_held(&mut s, &path);
    let rl = raster(&s);
    assert!(rl.data.is_none() && rl.is_reading() && rl.loading(), "{:?}", rl.error);
    assert!(rl.overview_progress().is_some(), "the status row offers Cancel");
    release.send(()).unwrap();
    frames_until_landed(&mut s);
    let rl = raster(&s);
    assert!(rl.error.is_none() && rl.embedded.is_some(), "{:?}", rl.error);
    assert!(same_pixels(rl.preview_ok("test fixture").unwrap(), &waited), "the pixels differ from the command line's");
    assert_eq!(rl.style, raster(&cli).style, "the style differs from the command line's");
    assert!(!s.can_undo() && !s.dirty(), "the landing was an edit");
    assert!(failures(&s).is_empty(), "{:?}", failures(&s));
    // Pasted project text.
    let text = serde_json::to_string(&cli.project).unwrap();
    let mut s = window();
    let (hold, release) = Hold::new();
    let installed = rustgis_data::progress::install(Some(hold));
    s.run("project.openText", &json!({"text": text})).unwrap();
    drop(installed);
    assert!(raster(&s).is_reading());
    release.send(()).unwrap();
    frames_until_landed(&mut s);
    assert!(same_pixels(raster(&s).preview_ok("test fixture").unwrap(), &waited));
}

/// A raster the project holds whose decoding is cancelled has no file for Reload Data: it says to
/// open the project again, and the project saved meanwhile keeps the raster it holds, which the
/// next open reads (#4383).
#[test]
fn a_cancelled_raster_the_project_holds_is_kept_when_saved() {
    let dir = dir("held-cancel");
    let path = saved_project_holding(&dir);
    let mut s = window();
    let release = open_held(&mut s, &path);
    raster(&s).cancel_overview();
    release.send(()).unwrap();
    frames_until_landed(&mut s);
    let rl = raster(&s);
    assert!(rl.data.is_none() && rl.embedded.is_some(), "{:?}", rl.error);
    assert!(rl.error.as_deref().is_some_and(|e| e.contains("cancelled") && e.contains("Open the project again")), "{:?}", rl.error);
    let again = dir.0.join("again.rgis");
    s.run("project.save", &json!({"path": again})).unwrap();
    let mut cli = Session::new(Project::default());
    cli.run("project.open", &json!({"path": again})).unwrap();
    assert!(raster(&cli).data.is_some(), "the saved project lost the raster it holds: {:?}", raster(&cli).error);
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

/// The failure of a raster read after its project shows is said once, though Undo brings back the
/// project of a step made while it was still being read (#5183).
#[test]
fn a_raster_failure_said_before_undo_isnt_said_again_after_it() {
    let dir = dir("gone-undo");
    let (path, tif) = saved_project(&dir);
    std::fs::remove_file(&tif).unwrap();
    let mut s = window();
    s.run("project.open", &json!({"path": path})).unwrap();
    // A step whose snapshot holds the raster as still being read.
    let id = s.map().layers.iter().find(|l| l.raster.is_some()).unwrap().id;
    s.run("layer.rename", &json!({"layer": id, "name": "heights"})).unwrap();
    frames_until_all_landed(&mut s);
    assert_eq!(failures(&s).len(), 1);
    s.undo();
    frames_until_all_landed(&mut s);
    s.notice_landed_rasters();
    let said = failures(&s);
    assert_eq!(said.len(), 1, "{said:?}");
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

/// What `project.open`'s session log entry says of the project's raster: its input for `dem.tif`.
fn logged_dem(s: &Session) -> Vec<rustgis_data::provenance::Fingerprint> {
    // The project's one raster is `dem.tif`.
    logged(s, "dem.tif")
}

/// What `project.open`'s session log entry says of the file named `name`.
fn logged(s: &Session, name: &str) -> Vec<rustgis_data::provenance::Fingerprint> {
    let open = s.log.entries().filter(|e| e.command == "project.open").last().unwrap();
    // The log may shorten the folder (`Session::redacted`).
    open.inputs.iter().filter(|i| i.path.ends_with(name)).cloned().collect()
}

/// The session log's entry for an open whose rasters are read after the project shows names each
/// raster file and says it isn't listed while it is read (CodeRabbit on #4624), then lists it as
/// any input, with the fingerprint a waiting open gives, once it lands (#4729).
#[test]
fn the_session_log_lists_a_raster_read_after_the_open_when_it_lands() {
    let dir = dir("log");
    let (path, _) = saved_project(&dir);
    let mut s = window();
    assert!(s.log.on());
    let release = open_held(&mut s, &path);
    let held = logged_dem(&s);
    assert!(held.len() == 1 && held[0].incomplete.as_deref().is_some_and(|w| w.contains("not listed")), "{held:?}");
    release.send(()).unwrap();
    frames_until_landed(&mut s);
    let landed = logged_dem(&s);
    assert!(landed.len() == 1 && landed[0].incomplete.is_none() && landed[0].size.is_some(), "{landed:?}");
    let mut waiting = Session::new(Project::default());
    waiting.run("project.open", &json!({"path": path})).unwrap();
    let after_waiting = logged_dem(&waiting);
    let inputs = |s: &Session| s.log.entries().filter(|e| e.command == "project.open").last().unwrap().inputs.clone();
    assert!(inputs(&s).iter().all(|i| i.incomplete.is_none()), "{:?}", inputs(&s));
    assert_eq!(landed, after_waiting);
    assert_eq!(inputs(&s), inputs(&waiting));
}

/// A read that is cancelled keeps the mark, with why (#4729).
#[test]
fn the_session_log_keeps_the_mark_with_the_reason_when_the_read_is_cancelled() {
    let dir = dir("log-cancel");
    let (path, _) = saved_project(&dir);
    let mut s = window();
    let release = open_held(&mut s, &path);
    raster(&s).cancel_overview();
    release.send(()).unwrap();
    frames_until_landed(&mut s);
    let named = logged_dem(&s);
    assert_eq!(named.len(), 1, "{named:?}");
    let mark = named[0].incomplete.as_deref().unwrap_or_default();
    assert!(mark.starts_with("read after the project showed: not listed (") && mark.contains("cancelled"), "{mark}");
    assert!(named[0].sha256.is_none() && named[0].size.is_none(), "{named:?}");
}

/// A read stopped by the next open keeps the mark, saying so; the next project's own file lists (#4729).
#[test]
fn the_session_log_keeps_the_mark_when_another_project_opens_first() {
    let dir = dir("log-replaced");
    let (path, _) = saved_project(&dir);
    let other_dir = self::dir("log-replacing");
    let (other_path, _) = saved_project(&other_dir);
    let mut s = window();
    let first = open_held(&mut s, &path);
    s.run("project.open", &json!({"path": other_path})).unwrap();
    let _ = first.send(());
    frames_until_landed(&mut s);
    let opens: Vec<_> = s.log.entries().filter(|e| e.command == "project.open").collect();
    assert_eq!(opens.len(), 2);
    let mark = |e: &crate::project_log::LogEntry| e.inputs.iter().filter_map(|i| i.incomplete.clone()).collect::<Vec<_>>();
    assert_eq!(mark(opens[0]), ["read after the project showed: not listed (another project was opened first)"]);
    assert!(mark(opens[1]).is_empty(), "{:?}", opens[1].inputs);
    assert!(opens[1].inputs.iter().any(|i| i.path.ends_with("dem.tif") && i.size.is_some()), "{:?}", opens[1].inputs);
}

/// A log cleared before the raster lands has nothing to amend: it stays empty of the open (#4729).
#[test]
fn a_raster_landing_after_the_log_is_cleared_adds_nothing() {
    let dir = dir("log-cleared");
    let (path, _) = saved_project(&dir);
    let mut s = window();
    let release = open_held(&mut s, &path);
    s.run("project.clearLog", &json!({})).unwrap();
    release.send(()).unwrap();
    frames_until_landed(&mut s);
    s.notice_landed_rasters();
    assert!(s.log.entries().all(|e| e.command == "project.clearLog" && e.inputs.is_empty()), "{:?}", s.log.entries().collect::<Vec<_>>());
}

/// With logging off at the open, no file is collected for the log, and none is queued (#4729).
#[test]
fn a_raster_read_after_an_open_with_logging_off_collects_nothing() {
    let dir = dir("log-off");
    let (path, _) = saved_project(&dir);
    let mut s = window();
    s.run("project.logCommands", &json!({"on": false})).unwrap();
    let release = open_held(&mut s, &path);
    release.send(()).unwrap();
    frames_until_landed(&mut s);
    s.run("project.logCommands", &json!({"on": true})).unwrap();
    assert!(s.log.entries().all(|e| e.command != "project.open"));
    assert!(s.landed_open_inputs.is_empty());
}

/// A file that reads at once may land inside the open command, before its entry is written (#4729).
#[test]
fn a_raster_landing_inside_the_open_is_listed_in_its_entry() {
    let dir = dir("log-inside");
    let (path, _) = saved_project(&dir);
    let mut s = window();
    s.run("project.open", &json!({"path": path})).unwrap();
    frames_until_landed(&mut s);
    let named = logged_dem(&s);
    assert!(named.len() == 1 && named[0].incomplete.is_none(), "{named:?}");
}

/// A script's open reads its rasters as it opens (`in_steps`), so it never takes the deferred path
/// and its entry lists them with no mark. A guard that this stays so, not a test of #4729: it
/// passes without the change.
#[test]
fn a_script_that_opens_a_project_has_its_raster_listed_in_its_entry() {
    let dir = dir("log-script");
    let (path, _) = saved_project(&dir);
    let mut s = window();
    s.run("script.run", &json!({"script": format!("project.open {}", json!({"path": path}))})).unwrap();
    frames_until_landed(&mut s);
    s.notice_landed_rasters();
    let entry = s.log.entries().find(|e| e.command == "script.run").unwrap();
    let named: Vec<_> = entry.inputs.iter().filter(|i| i.path.ends_with("dem.tif")).collect();
    assert!(named.iter().all(|i| i.incomplete.is_none()), "{named:?}");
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
    // Relief is drawn on a Web Mercator map: the map stays in it, not the DEM's system.
    s.project.crs_from_first_layer = false;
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

/// A large tiled GeoTIFF is read in place after its project shows (#4383): its overview lands as
/// the window draws, the layer still read in place, as a waited read has it. The in-place reader is
/// the whole process's: this test's holds its own file's answer until the test lets it go, hands
/// any other to the one `Session::new` installs, and is set again should another test's session
/// have put that one back first.
#[test]
fn a_tiled_file_is_read_in_place_after_its_project_shows() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = dir("tiled");
    let tif = super::tiled_files::checkerboard(&dir.0);
    // Admitted by the app's probe: past this thread's limit for a file held whole.
    let _held = super::tiled_files::HeldWhole::at(1_000_000);
    let path = dir.0.join("project.rgis");
    let mut saver = Session::new(Project::default());
    saver.run("layer.addData", &json!({"path": tif})).unwrap();
    saver.run("project.save", &json!({"path": path})).unwrap();
    let mut cli = Session::new(Project::default());
    cli.run("project.open", &json!({"path": path})).unwrap();
    assert!(raster(&cli).tiled && raster(&cli).data.is_some(), "{:?}", raster(&cli).error);
    let own = dir.0.to_string_lossy().into_owned();
    for _ in 0..100 {
        let mut s = window();
        let asked = Arc::new(AtomicBool::new(false));
        let (release, held) = channel::<()>();
        let held = Arc::new(Mutex::new(held));
        let (seen, own) = (asked.clone(), own.clone());
        rustgis_map::raster::set_in_place_reader(move |address, done| {
            if !address.contains(&own) {
                return crate::render::rustgis_tiles::cog::raster::overview(address, done);
            }
            seen.store(true, Ordering::Relaxed);
            let (address, held) = (address.to_string(), held.clone());
            let answer = move || {
                // test-wait: the test lets the overview go once it has seen it under way.
                let _ = held.lock().unwrap().recv_timeout(std::time::Duration::from_secs(30));
                crate::render::rustgis_tiles::cog::raster::overview(&address, done);
            };
            std::thread::Builder::new().spawn(answer).unwrap();
        });
        s.run("project.open", &json!({"path": path})).unwrap();
        if !asked.load(Ordering::Relaxed) {
            continue;
        }
        let rl = raster(&s);
        assert!(rl.tiled && rl.data.is_none() && rl.is_reading(), "the tiled file was read as its project opened: {:?}", rl.error);
        release.send(()).unwrap();
        frames_until_landed(&mut s);
        let rl = raster(&s);
        assert!(rl.tiled && rl.reads_in_place(), "no longer read in place");
        assert!(
            same_pixels(rl.preview_ok("test fixture").unwrap(), raster(&cli).preview_ok("test fixture").unwrap()),
            "its overview differs from the command line's"
        );
        assert!(!s.can_undo() && !s.dirty());
        return;
    }
    panic!("the in-place reader was never asked for the tiled file as its project opened");
}

/// Export Raster on the window's thread of a tiled file whose overview is still being read is
/// refused, rather than waiting for it and then reading the whole file there.
#[test]
fn export_raster_on_the_window_thread_refuses_a_tiled_file_still_being_read() {
    let dir = dir("export-tiled-pending");
    let _held = super::tiled_files::HeldWhole::at(1_000_000);
    let path = saved_tiled_project(&dir);
    let out = dir.0.join("out.tif");
    let (mut s, release) = window_with_a_tiled_file(&dir, &path, false);
    s.on_window_thread = true;
    assert!(raster(&s).data.is_none() && raster(&s).is_reading());
    let refused = s.run("share.exportRaster", &json!({"path": out}));
    // An export that waited has landed the read and dropped its hold: nothing left to release.
    let _ = release.send(());
    frames_until_landed(&mut s);
    let refused = refused.unwrap_err();
    assert!(refused.contains("from the ribbon"), "{refused}");
    assert!(!out.exists(), "a refused export wrote its file");
}

/// A large tiled GeoTIFF whose in-place read fails after its project shows is read whole off the
/// window, as a waited read falls back to reading it whole, so the layer has its pixels rather
/// than an error (#4383). The in-place reader is the whole process's: this test's fails its own
/// file alone, hands any other to the one `Session::new` installs, and is set again should another
/// test's session have put that one back first.
#[test]
fn a_tiled_file_whose_in_place_read_fails_is_read_whole_after_its_project_shows() {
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
        let release = open_held(&mut s, &path);
        if !asked.load(Ordering::Relaxed) {
            let _ = release.send(());
            continue;
        }
        assert!(raster(&s).data.is_none() && raster(&s).is_reading(), "the tiled file was read as its project opened");
        release.send(()).unwrap();
        frames_until_landed(&mut s);
        let rl = raster(&s);
        assert!(rl.data.is_some() && !rl.tiled, "the tiled file wasn't read whole after its project showed: {:?}", rl.error);
        let d = rl.preview_ok("test fixture").unwrap();
        assert_eq!((d.width, d.height), (1024, 1024), "not the whole file");
        assert!(failures(&s).is_empty(), "{:?}", failures(&s));
        return;
    }
    panic!("the in-place reader was never asked for the tiled file as its project opened");
}

/// A tiled file's read after its project shows that is cancelled stays unread when a later command
/// repairs the project around what it adds (a layer file): it isn't read again, waited for, past
/// the user's Cancel (CodeRabbit on #5226). Its in-place read fails here, so the whole read that
/// follows is the one held and cancelled; the reader is set as in the test above.
#[test]
fn a_cancelled_tiled_read_is_not_read_again_by_a_layer_file_added_later() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = dir("tiled-cancel-then-add");
    let tif = super::tiled_files::checkerboard(&dir.0);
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
        let release = open_held(&mut s, &path);
        if !asked.load(Ordering::Relaxed) {
            let _ = release.send(());
            continue;
        }
        let id = s.map().layers[0].id;
        raster(&s).cancel_overview();
        release.send(()).unwrap();
        frames_until_landed(&mut s);
        assert!(raster(&s).tiled && raster(&s).error.is_some(), "{:?}", raster(&s).error);
        let mut copy = s.map().layers[0].clone();
        copy.name = "checks copy".into();
        let file = String::from_utf8(crate::project::layer_file_bytes(&copy).unwrap()).unwrap();
        s.run("layer.addLayerFile", &json!({"text": file})).unwrap();
        let rl = s.map().layer(id).and_then(|l| l.raster.as_ref()).unwrap();
        assert!(rl.data.is_none() && !rl.is_reading(), "the cancelled tiled read was read again by a layer file added later");
        assert!(rl.error.as_deref().is_some_and(|e| e.contains("cancelled")), "{:?}", rl.error);
        return;
    }
    panic!("the in-place reader was never asked for the tiled file as its project opened");
}

/// A window that opened the project of one tiled file in `dir`, its raster read held until the
/// sender is used. Its in-place read is answered by an error when `fails`, else by the reader
/// `Session::new` installs, which any other file's goes to too. Tried again should another test's
/// session have put that one back before it was asked, as above.
fn window_with_a_tiled_file(dir: &Dir, path: &std::path::Path, fails: bool) -> (Session, Sender<()>) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let own = dir.0.to_string_lossy().into_owned();
    for _ in 0..100 {
        let mut s = window();
        let asked = Arc::new(AtomicBool::new(false));
        let (seen, own) = (asked.clone(), own.clone());
        rustgis_map::raster::set_in_place_reader(move |address, done| {
            if address.contains(&own) {
                seen.store(true, Ordering::Relaxed);
                if fails {
                    return done(Err("the in-place reader failed".to_string()));
                }
            }
            crate::render::rustgis_tiles::cog::raster::overview(address, done);
        });
        let release = open_held(&mut s, path);
        if asked.load(Ordering::Relaxed) {
            return (s, release);
        }
        let _ = release.send(());
    }
    panic!("the in-place reader was never asked for the tiled file as its project opened");
}

/// A project of the one tiled file `checks.tif`, with a PAM sidecar, saved in `dir`.
fn saved_tiled_project(dir: &Dir) -> std::path::PathBuf {
    let tif = super::tiled_files::checkerboard(&dir.0);
    std::fs::write(dir.0.join("checks.tif.aux.xml"), "<PAMDataset></PAMDataset>").unwrap();
    let path = dir.0.join("project.rgis");
    let mut saver = Session::new(Project::default());
    saver.run("layer.addData", &json!({"path": tif})).unwrap();
    saver.run("project.save", &json!({"path": path})).unwrap();
    path
}

/// A large tiled GeoTIFF read in place after its project shows is in the open's log entry like any
/// other raster: marked while it is read, then listed with its sidecar, as a waiting open lists it
/// (#5265).
#[test]
fn the_session_log_lists_a_tiled_file_read_in_place_after_the_open() {
    let dir = dir("log-tiled");
    // Admitted by the app's probe: past this thread's limit for a file held whole.
    let _held = super::tiled_files::HeldWhole::at(1_000_000);
    let path = saved_tiled_project(&dir);
    let (mut s, release) = window_with_a_tiled_file(&dir, &path, false);
    let held = logged(&s, "checks.tif");
    let marks: Vec<_> = held.iter().map(|i| i.incomplete.as_deref()).collect();
    assert_eq!(marks, [Some("read after the project showed: not listed")], "{held:?}");
    release.send(()).unwrap();
    frames_until_landed(&mut s);
    assert!(raster(&s).tiled, "{:?}", raster(&s).error);
    let landed = logged(&s, "checks.tif");
    assert!(landed.len() == 1 && landed[0].incomplete.is_none() && landed[0].size.is_some(), "{landed:?}");
    assert_eq!(logged(&s, "checks.tif.aux.xml").len(), 1);
    let mut waiting = Session::new(Project::default());
    waiting.run("project.open", &json!({"path": path})).unwrap();
    assert!(raster(&waiting).tiled, "{:?}", raster(&waiting).error);
    let inputs = |s: &Session| s.log.entries().filter(|e| e.command == "project.open").last().unwrap().inputs.clone();
    assert_eq!(inputs(&s), inputs(&waiting));
}

/// One whose in-place read fails is listed once the whole read that follows lands (#5265).
#[test]
fn the_session_log_lists_a_tiled_file_read_whole_after_its_in_place_read_fails() {
    let dir = dir("log-tiled-fallback");
    let _held = super::tiled_files::HeldWhole::at(1_000_000);
    let path = saved_tiled_project(&dir);
    let (mut s, release) = window_with_a_tiled_file(&dir, &path, true);
    let held = logged(&s, "checks.tif");
    let marks: Vec<_> = held.iter().map(|i| i.incomplete.as_deref()).collect();
    assert_eq!(marks, [Some("read after the project showed: not listed")], "{held:?}");
    release.send(()).unwrap();
    frames_until_landed(&mut s);
    assert!(!raster(&s).tiled && raster(&s).data.is_some(), "{:?}", raster(&s).error);
    let landed = logged(&s, "checks.tif");
    assert!(landed.len() == 1 && landed[0].incomplete.is_none() && landed[0].size.is_some(), "{landed:?}");
}

/// One whose whole read is cancelled keeps the mark, with why (#5265).
#[test]
fn the_session_log_says_why_a_tiled_file_read_after_the_open_was_cancelled() {
    let dir = dir("log-tiled-cancel");
    let _held = super::tiled_files::HeldWhole::at(1_000_000);
    let path = saved_tiled_project(&dir);
    let (mut s, release) = window_with_a_tiled_file(&dir, &path, true);
    raster(&s).cancel_overview();
    release.send(()).unwrap();
    frames_until_landed(&mut s);
    let named = logged(&s, "checks.tif");
    assert_eq!(named.len(), 1, "{named:?}");
    let mark = named[0].incomplete.as_deref().unwrap_or_default();
    assert!(mark.starts_with("read after the project showed: not listed (") && mark.contains("cancelled"), "{mark}");
    assert!(named[0].size.is_none(), "{named:?}");
}

/// A project whose saved terrain block stands on `terrain.tif`, a DEM written again over Alaska
/// since it was saved, so the block's box misses it entirely. Gives the project's path.
fn saved_block_off_its_changed_dem(dir: &Dir) -> std::path::PathBuf {
    use base64::Engine;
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
    std::fs::write(&tif, geotiff::write(&dem(), 0).unwrap()).unwrap();
    path
}

/// A saved terrain block's DEM is read after the project shows (#4383). A block that no longer
/// lies on it is dropped once it lands, said, as the command line's open drops it: with no Undo
/// step and the project unchanged.
#[test]
fn a_block_off_its_changed_dem_is_dropped_as_its_dem_lands_without_an_edit() {
    let dir = dir("block-dem");
    let path = saved_block_off_its_changed_dem(&dir);
    let mut cli = Session::new(Project::default());
    cli.run("project.open", &json!({"path": path})).unwrap();
    assert!(cli.map().view.terrain.as_ref().unwrap().block.is_none(), "the command line kept the block");
    let mut s = window();
    let release = open_held(&mut s, &path);
    assert!(raster(&s).is_reading(), "the DEM was read as the project opened");
    assert!(s.map().view.terrain.as_ref().unwrap().block.is_some(), "the block was dropped before its DEM was read");
    release.send(()).unwrap();
    frames_until_landed(&mut s);
    let terrain = s.map().view.terrain.as_ref().unwrap();
    assert!(terrain.block.is_none(), "the block off its DEM was kept");
    assert!(s.notices.iter().any(|n| n.text.contains("block")), "the block was dropped without a word");
    assert!(!s.can_undo(), "the block was dropped as an edit to undo");
    assert!(!s.dirty(), "the project shows changes it doesn't have");
    assert_eq!(s.map().view, cli.map().view, "the map's view differs from the command line's");
    // Later frames leave it so.
    s.notice_landed_rasters();
    assert!(!s.can_undo() && !s.dirty());
}

/// A command that replaces the project and then fails gives the project back with its DEM still
/// being read: a block off it is dropped when it lands as the open would have dropped it, with no
/// Undo step (CodeRabbit on #5226).
#[test]
fn a_block_off_its_dem_is_dropped_without_an_edit_after_a_replacement_rolled_back() {
    let dir = dir("block-dem-rollback");
    let path = saved_block_off_its_changed_dem(&dir);
    let mut s = window();
    let release = open_held(&mut s, &path);
    let failed = s.guarded("replace-and-fail", true, |s| {
        s.run("project.new", &json!({})).unwrap();
        Err("a later step failed".to_string())
    });
    assert!(failed.is_err());
    assert!(s.map().view.terrain.as_ref().unwrap().block.is_some(), "the project wasn't given back");
    release.send(()).unwrap();
    frames_until_landed(&mut s);
    assert!(s.map().view.terrain.as_ref().unwrap().block.is_none(), "the block off its DEM was kept");
    assert!(!s.can_undo(), "the block was dropped as an edit to undo");
    assert!(!s.dirty(), "the project shows changes it doesn't have");
}

/// Once something has been done in the project while its DEM was read, a block off it is dropped
/// as an edit, which Undo takes back, as for any DEM that lands later (#4383).
#[test]
fn a_block_off_its_dem_is_dropped_as_an_edit_after_another_edit() {
    let dir = dir("block-dem-edit");
    let path = saved_block_off_its_changed_dem(&dir);
    let mut s = window();
    let release = open_held(&mut s, &path);
    s.run("map.basemap", &json!({"name": "blank"})).unwrap();
    let edits = s.undo_depth();
    assert!(edits > 0, "nothing was done meanwhile");
    release.send(()).unwrap();
    let deadline = web_time::Instant::now() + std::time::Duration::from_secs(30);
    while s.map().layers.iter().filter_map(|l| l.raster.as_ref()).any(|r| r.is_reading()) {
        assert!(web_time::Instant::now() < deadline, "the rasters never landed");
        s.notice_landed_rasters();
        std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: a frame of the window, 10 ms on
    }
    s.notice_landed_rasters();
    assert!(s.map().view.terrain.as_ref().unwrap().block.is_none(), "the block off its DEM was kept");
    assert_eq!(s.undo_depth(), edits + 1, "the drop wasn't an edit of its own");
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.map().view.terrain.as_ref().unwrap().block.is_some());
}

/// A window's read of a project leaves the raster it holds to be decoded once the project shows
/// (#4383); the command line's decodes it as it reads.
#[test]
fn a_raster_the_project_holds_is_left_by_a_windows_read_of_the_project() {
    use base64::Engine;
    let mut held = Session::new(Project::default());
    let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write(&dem(), 0).unwrap());
    held.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": data})).unwrap();
    let text = serde_json::to_string(&held.project).unwrap();
    let s = window();
    let read = |defer| {
        let (project, _) = Project::from_json_within(&text, s.file_reach(&json!({})), defer).unwrap();
        project.maps.iter().flat_map(|m| &m.layers).find_map(|l| l.raster.clone()).unwrap()
    };
    let left = read(true);
    assert!(left.data.is_none() && !left.is_reading() && left.error.is_none(), "{:?}", left.error);
    assert!(read(false).data.is_some());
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

/// Amending an open's entry (#4729): the entry by its sequence number, the mark replaced once the
/// file's reads have all landed, kept with why when one failed, the limit still holding, and a mark
/// the limit cut counted out of `inputs_omitted` when its file lands.
#[test]
fn an_open_entry_is_amended_by_its_sequence_and_stays_within_the_limit() {
    use crate::project_log::{LOG_LIST_ITEMS, Landing, LogEntry, OPEN_READ_MARK, SessionLog};
    use rustgis_data::provenance::Fingerprint;
    let print = |path: &str, mark: Option<&str>| Fingerprint {
        path: path.into(),
        size: mark.is_none().then_some(1),
        modified_ns: None,
        sha256: None,
        hash_unavailable: None,
        incomplete: mark.map(str::to_string),
    };
    let landing = |finished: bool, failed: bool, why: Option<&str>| Landing {
        prints: vec![print("/d/dem.tif", None), print("/d/dem.tif.aux.xml", None), print("/d/dem.tfw", None)],
        why: why.map(str::to_string),
        finished,
        failed,
    };
    let mut inputs: Vec<Fingerprint> = (0..LOG_LIST_ITEMS - 1).map(|i| print(&format!("/d/f{i:03}.tif"), None)).collect();
    inputs.push(print("/d/dem.tif", Some(OPEN_READ_MARK)));
    let open = |ok: bool, inputs: Vec<Fingerprint>| LogEntry { command: "project.open".into(), ok, inputs, ..Default::default() };
    let mut log = SessionLog::default();
    log.push(open(true, Vec::new()));
    log.push(open(true, inputs.clone()));
    log.push(open(true, Vec::new()));
    let seq = log.entries().nth(1).unwrap().seq;
    assert_eq!(log.entries().map(|e| e.inputs.len()).collect::<Vec<_>>(), [0, LOG_LIST_ITEMS, 0]);
    // An entry that isn't there, and one that failed, take nothing.
    assert!(!log.amend_open_inputs(99, "/d/dem.tif", landing(true, false, None)));
    // A read of the file lands while another is still to: its files are listed, its mark stays.
    assert!(log.amend_open_inputs(seq, "/d/dem.tif", landing(false, false, None)));
    let entry = log.entries().nth(1).unwrap();
    assert_eq!(entry.inputs.iter().filter(|i| i.incomplete.is_some()).count(), 1, "the mark stays while a read is to land");
    assert_eq!(entry.inputs.len(), LOG_LIST_ITEMS);
    // The last lands: the mark goes, its place not refilled with what was cut. The 3 listed again
    // (one observation however many reads) add nothing: 99 others and 3 listed are 102, 99 kept.
    assert!(log.amend_open_inputs(seq, "/d/dem.tif", landing(true, false, None)));
    let entries: Vec<_> = log.entries().collect();
    assert!(entries[0].inputs.is_empty() && entries[2].inputs.is_empty());
    assert!(entries[1].inputs.iter().all(|i| i.incomplete.is_none()));
    assert_eq!((entries[1].inputs.len(), entries[1].inputs_omitted), (LOG_LIST_ITEMS - 1, 3));
    // A read that failed says why on the mark, which stays when the last read lands.
    let mut log = SessionLog::default();
    log.push(open(true, vec![print("/d/dem.tif", Some(OPEN_READ_MARK))]));
    let seq = log.entries().next().unwrap().seq;
    let failed = Landing { prints: Vec::new(), why: Some("you cancelled".into()), finished: false, failed: true };
    assert!(log.amend_open_inputs(seq, "/d/dem.tif", failed));
    assert!(log.amend_open_inputs(
        seq,
        "/d/dem.tif",
        Landing { prints: vec![print("/d/dem.tif", None)], why: None, finished: true, failed: true }
    ));
    let kept = log.entries().next().unwrap();
    let marks: Vec<_> = kept.inputs.iter().filter_map(|i| i.incomplete.as_deref()).collect();
    assert_eq!(marks, ["read after the project showed: not listed (you cancelled)"]);
    assert!(kept.inputs.iter().any(|i| i.size == Some(1)));
    // A mark the limit cut was counted in `inputs_omitted`: its file landing takes it out of that
    // count, and what it lists past the limit is counted in turn.
    let mut cut = open(true, (0..LOG_LIST_ITEMS).map(|i| print(&format!("/d/f{i:03}.tif"), None)).collect());
    cut.inputs_omitted = 1;
    let mut log = SessionLog::default();
    log.push(cut);
    let seq = log.entries().next().unwrap().seq;
    assert!(log.amend_open_inputs(
        seq,
        "/d/dem.tif",
        Landing { prints: vec![print("/d/dem.tif", None)], why: None, finished: true, failed: false }
    ));
    assert_eq!(log.entries().next().unwrap().inputs_omitted, 1, "one file, one fingerprint: the mark's place");
    // A cleared log has nothing to amend.
    log.clear();
    assert!(!log.amend_open_inputs(seq, "/d/dem.tif", landing(true, false, None)));
}

/// A project of `n` raster layers, each read from its own file with a PAM sidecar beside it (two
/// files each for the session log), saved in `dir`.
fn saved_project_of_many(dir: &Dir, n: usize) -> std::path::PathBuf {
    let mut s = Session::new(Project::default());
    for i in 0..n {
        let tif = dir.0.join(format!("r{i:02}.tif"));
        std::fs::write(&tif, geotiff::write(&dem(), 0).unwrap()).unwrap();
        std::fs::write(dir.0.join(format!("r{i:02}.tif.aux.xml")), "<PAMDataset></PAMDataset>").unwrap();
        s.run("layer.addData", &json!({"path": tif})).unwrap();
    }
    let path = dir.0.join("project.rgis");
    s.run("project.save", &json!({"path": path})).unwrap();
    path
}

/// Draws frames until none of the project's rasters is being read.
fn frames_until_all_landed(s: &mut Session) {
    let deadline = web_time::Instant::now() + std::time::Duration::from_secs(60);
    let reading =
        |s: &Session| s.project.maps.iter().flat_map(|m| m.layers.iter()).filter_map(|l| l.raster.as_ref()).any(|r| r.is_reading());
    while reading(s) {
        assert!(web_time::Instant::now() < deadline, "the rasters never landed");
        s.notice_landed_rasters();
        std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: a frame of the window, 10 ms on
    }
    s.notice_landed_rasters();
}

fn omission_notices(s: &Session) -> Vec<String> {
    s.notices.iter().filter(|n| n.text.starts_with("Session log omitted ")).map(|n| n.text.to_string()).collect()
}

/// Opens the many-raster project held, so that its entry (61 inputs: the project and a mark each)
/// is within the limit, and gives how many fingerprints a waiting open omits (all its files listed:
/// the project, and each raster with its sidecar) with the window session, its open held.
fn held_many(dir: &Dir) -> (Session, Sender<()>, u64) {
    let path = saved_project_of_many(dir, 60);
    let mut waiting = Session::new(Project::default());
    waiting.run("project.open", &json!({"path": path})).unwrap();
    let omitted = waiting.log.entries().filter(|e| e.command == "project.open").last().unwrap().inputs_omitted;
    assert!(omitted > 0, "the premise: the project's files are more than the log keeps");
    let mut s = window();
    let release = open_held(&mut s, &path);
    let open = s.log.entries().filter(|e| e.command == "project.open").last().unwrap();
    assert!(
        open.inputs_omitted == 0 && open.inputs.len() < crate::project_log::LOG_LIST_ITEMS,
        "the premise: the held open is within the limit"
    );
    assert!(omission_notices(&s).is_empty());
    (s, release, omitted)
}

/// Rasters landing in the newest entry take its inputs past the limit: said once, with the total
/// of what was left out, however many landings add to it (#4729).
#[test]
fn rasters_landing_past_the_limit_in_the_newest_entry_say_so_once() {
    let dir = dir("log-limit-newest");
    let (mut s, release, omitted) = held_many(&dir);
    release.send(()).unwrap();
    frames_until_all_landed(&mut s);
    let open = s.log.entries().filter(|e| e.command == "project.open").last().unwrap();
    assert_eq!(open.inputs_omitted, omitted);
    let expected = format!("Session log omitted {omitted} input fingerprints from this entry (limit 100)");
    assert_eq!(omission_notices(&s), [expected.as_str()]);
    assert!(
        s.notices.iter().any(|n| n.text == expected && n.translated(|k, _| format!("<{k}>")).is_some()),
        "omission notice should be localized"
    );
    let report = s.problem_report(&crate::problem_report::About::default());
    assert!(report.contains(&expected), "problem report should reflect updated omission count:\n{report}");
}

/// The same once another command's entry is newest: the open's notice is updated, not another
/// said for each landing (#4729).
#[test]
fn rasters_landing_past_the_limit_after_another_command_say_so_once() {
    let dir = dir("log-limit-later");
    let (mut s, release, omitted) = held_many(&dir);
    // Always logged, and changes nothing the held reads could stop on.
    s.run("project.logCommands", &json!({"on": true})).unwrap();
    assert_eq!(s.log.entries().last().unwrap().command, "project.logCommands");
    release.send(()).unwrap();
    frames_until_all_landed(&mut s);
    let open = s.log.entries().filter(|e| e.command == "project.open").last().unwrap();
    assert_eq!(open.inputs_omitted, omitted);
    let expected = format!("Session log omitted {omitted} input fingerprints from an earlier entry (limit 100)");
    assert_eq!(omission_notices(&s), [expected.as_str()]);
    assert!(
        s.notices.iter().any(|n| n.text == expected && n.translated(|k, _| format!("<{k}>")).is_some()),
        "omission notice should be localized"
    );
    let report = s.problem_report(&crate::problem_report::About::default());
    assert!(report.contains(&expected), "problem report should reflect updated omission count:\n{report}");
}

/// A landing that stays within the limit says nothing of omissions (#4729).
#[test]
fn a_raster_landing_within_the_limit_says_nothing_of_omissions() {
    let dir = dir("log-limit-under");
    let (path, _) = saved_project(&dir);
    let mut s = window();
    let release = open_held(&mut s, &path);
    release.send(()).unwrap();
    frames_until_landed(&mut s);
    assert!(omission_notices(&s).is_empty(), "{:?}", omission_notices(&s));
    assert_eq!(s.log.entries().filter(|e| e.command == "project.open").last().unwrap().inputs_omitted, 0);
}

/// A project of two layers that read the one file `dem.tif`, saved in `dir`.
fn saved_project_of_one_file_twice(dir: &Dir) -> std::path::PathBuf {
    let tif = dir.0.join("dem.tif");
    std::fs::write(&tif, geotiff::write(&dem(), 0).unwrap()).unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": tif})).unwrap();
    s.run("layer.addData", &json!({"path": tif})).unwrap();
    assert_eq!(s.map().layers.iter().filter(|l| l.raster.is_some()).count(), 2);
    let path = dir.0.join("project.rgis");
    s.run("project.save", &json!({"path": path})).unwrap();
    path
}

/// A landing made up as the `nth` raster layer's read of `dem.tif` would give it: `size` bytes.
fn synthetic_landing(s: &Session, nth: usize, size: u64) -> crate::project_log::LandedOpenInput {
    let rl = s.map().layers.iter().filter_map(|l| l.raster.as_ref()).nth(nth).unwrap();
    let path = rl.path.clone().unwrap();
    let read_id = rl.read_inputs_id().unwrap();
    let absolute = std::path::absolute(&path).unwrap().display().to_string();
    let print = rustgis_data::provenance::Fingerprint {
        path: absolute,
        size: Some(size),
        modified_ns: None,
        sha256: None,
        hash_unavailable: Some("streamed or random-access read; metadata only".into()),
        incomplete: None,
    };
    crate::project_log::LandedOpenInput::new(s.opened, read_id, path, Ok(vec![print]))
}

/// Turning Log Commands off keeps what the log holds as it is: a raster landing after that leaves
/// the open's entry with its mark, and nothing waits to be added later (#4729).
#[test]
fn a_raster_landing_after_logging_is_turned_off_leaves_the_entry_as_it_was() {
    let dir = dir("log-turned-off");
    let (path, _) = saved_project(&dir);
    let mut s = window();
    let release = open_held(&mut s, &path);
    s.run("project.logCommands", &json!({"on": false})).unwrap();
    release.send(()).unwrap();
    frames_until_landed(&mut s);
    s.notice_landed_rasters();
    let named = logged_dem(&s);
    assert_eq!(named.len(), 1, "{named:?}");
    assert_eq!(named[0].incomplete.as_deref(), Some("read after the project showed: not listed"), "{named:?}");
    assert!(named[0].size.is_none() && named[0].sha256.is_none(), "{named:?}");
    assert!(s.landed_open_inputs.is_empty());
}

/// More deferred files than the entry keeps: the marks the limit cut are still reads under way,
/// and their landings count in `inputs_omitted` as the others' do (CodeRabbit on #4836).
#[test]
fn rasters_whose_marks_the_limit_cut_still_count_when_they_land() {
    let dir = dir("log-limit-cut-marks");
    let path = saved_project_of_many(&dir, 101);
    let mut waiting = Session::new(Project::default());
    waiting.run("project.open", &json!({"path": path})).unwrap();
    let omitted = waiting.log.entries().filter(|e| e.command == "project.open").last().unwrap().inputs_omitted;
    // The project, and each file with its sidecar: 203 fingerprints, 100 kept.
    assert_eq!(omitted, 103);
    let mut s = window();
    let release = open_held(&mut s, &path);
    let held = s.log.entries().filter(|e| e.command == "project.open").last().unwrap();
    assert!(held.inputs_omitted > 0 && held.inputs.iter().all(|i| i.incomplete.is_some()), "the premise: marks were cut");
    release.send(()).unwrap();
    frames_until_all_landed(&mut s);
    let open = s.log.entries().filter(|e| e.command == "project.open").last().unwrap();
    assert_eq!(open.inputs_omitted, omitted);
    assert!(open.inputs.iter().all(|i| i.incomplete.is_none()), "{:?}", open.inputs.iter().filter(|i| i.incomplete.is_some()).count());
    assert_eq!(omission_notices(&s), [format!("Session log omitted {omitted} input fingerprints from this entry (limit 100)")]);
}

/// Two layers reading one file: the file's mark goes only when both reads have landed, and what
/// each saw is listed, the file having changed between them (CodeRabbit on #4836).
#[test]
fn two_layers_reading_one_file_list_what_each_read_saw() {
    let dir = dir("log-same-file-twice");
    let path = saved_project_of_one_file_twice(&dir);
    let mut s = window();
    let release = open_held(&mut s, &path);
    let first = synthetic_landing(&s, 0, 111);
    s.landed_open_inputs.push(first);
    s.apply_landed_open_inputs(false);
    let after_first = logged_dem(&s);
    assert!(after_first.iter().any(|i| i.size == Some(111)), "{after_first:?}");
    assert!(after_first.iter().any(|i| i.incomplete.is_some()), "the second read is still to land: {after_first:?}");
    let second = synthetic_landing(&s, 1, 222);
    s.landed_open_inputs.push(second);
    s.apply_landed_open_inputs(false);
    let both = logged_dem(&s);
    assert!(both.iter().all(|i| i.incomplete.is_none()), "{both:?}");
    assert_eq!(both.iter().filter_map(|i| i.size).collect::<Vec<_>>(), [111, 222], "{both:?}");
    // The reads still held land as well: nothing more to say, nothing said twice.
    release.send(()).unwrap();
    frames_until_all_landed(&mut s);
    assert_eq!(logged_dem(&s), both);
}

/// One read of the file fails and the other lands: the file is listed, and its mark stays, with why.
#[test]
fn two_layers_reading_one_file_one_failing_keep_the_mark_and_list_the_file() {
    let dir = dir("log-same-file-failing");
    let path = saved_project_of_one_file_twice(&dir);
    let mut s = window();
    let release = open_held(&mut s, &path);
    let first = synthetic_landing(&s, 0, 111);
    let second_id = s.map().layers.iter().filter_map(|l| l.raster.as_ref()).nth(1).unwrap().read_inputs_id().unwrap();
    let failed = crate::project_log::LandedOpenInput::new(s.opened, second_id, first.path().to_string(), Err("it went wrong".into()));
    s.landed_open_inputs.push(failed);
    s.landed_open_inputs.push(first);
    s.apply_landed_open_inputs(false);
    let named = logged_dem(&s);
    let marks: Vec<_> = named.iter().filter_map(|i| i.incomplete.as_deref()).collect();
    assert_eq!(marks, ["read after the project showed: not listed (it went wrong)"], "{named:?}");
    assert!(named.iter().any(|i| i.size == Some(111)), "{named:?}");
    release.send(()).unwrap();
    frames_until_all_landed(&mut s);
}

/// An open whose command fails later is rolled back, the project and its number with it: what it
/// left to land must not be found by the next open, which has the same number and file (#4729).
#[test]
fn an_open_rolled_back_leaves_no_reads_for_the_next_open_of_the_same_number() {
    let dir = dir("log-rolled-back");
    let (path, _) = saved_project(&dir);
    let mut s = window();
    let before = s.opened;
    // Captured as a command that is logged is, so the open's reads are noted.
    let capture = rustgis_data::provenance::Capture::start();
    let failed = s.guarded("test", true, |s| {
        s.run("project.open", &json!({"path": path})).unwrap();
        Err("a later step failed".to_string())
    });
    drop(capture);
    assert!(failed.is_err());
    assert_eq!(s.opened, before, "the project's number rolled back with it");
    assert!(s.open_reads.is_empty() && s.landed_open_inputs.is_empty(), "nothing is left to land for a project that was rolled back");
    let release = open_held(&mut s, &path);
    release.send(()).unwrap();
    frames_until_landed(&mut s);
    let named = logged_dem(&s);
    assert!(named.len() == 1 && named[0].incomplete.is_none() && named[0].size.is_some(), "{named:?}");
}

/// Rolling back a command that replaced project A with project B leaves A's pending open reads
/// intact and adds no false stop reason to A's entry; when A's read lands, A's entry lists it.
/// When the replacement commits instead, A's entry gets the replaced reason (#4729).
#[test]
fn rolling_back_a_project_replacement_keeps_the_restored_projects_open_reads() {
    let dir_a = dir("log-rollback-a");
    let (path_a, _) = saved_project(&dir_a);
    let dir_b = dir("log-rollback-b");
    let (path_b, _) = saved_project(&dir_b);
    let mut s = window();
    let release_a = open_held(&mut s, &path_a);
    let failed = s.guarded("replace-and-fail", true, |s| {
        s.run("project.open", &json!({"path": path_b})).unwrap();
        Err("a later step failed".to_string())
    });
    assert!(failed.is_err());
    // A's entry must still hold the plain mark, never "another project was opened first".
    let before_land = s.log.entries().find(|e| e.command == "project.open").unwrap();
    let marks: Vec<_> = before_land.inputs.iter().filter_map(|i| i.incomplete.as_deref()).collect();
    assert_eq!(marks, [crate::project_log::OPEN_READ_MARK], "{:?}", before_land.inputs);
    release_a.send(()).unwrap();
    frames_until_landed(&mut s);
    let after_land = s.log.entries().find(|e| e.command == "project.open").unwrap();
    let dem: Vec<_> = after_land.inputs.iter().filter(|i| i.path.ends_with("dem.tif")).collect();
    assert!(dem.len() == 1 && dem[0].incomplete.is_none() && dem[0].size.is_some(), "{dem:?}");

    // Now replace A with B inside a guarded command that commits: A's held read gets the reason.
    let release_a2 = open_held(&mut s, &path_a);
    let committed = s.guarded("replace-and-commit", true, |s| s.run("project.open", &json!({"path": path_b})));
    assert!(committed.is_ok());
    let _ = release_a2.send(());
    frames_until_landed(&mut s);
    let opens: Vec<_> = s.log.entries().filter(|e| e.command == "project.open").collect();
    // The nested `project.open` inside `guarded` writes no entry of its own; the last `project.open`
    // entry is `release_a2`'s open of A, whose replacement committed.
    let replaced_a = opens.last().unwrap();
    let replaced_marks: Vec<_> = replaced_a.inputs.iter().filter_map(|i| i.incomplete.as_deref()).collect();
    assert_eq!(replaced_marks, ["read after the project showed: not listed (another project was opened first)"]);
}

/// Reloading a raster while its open read is still in flight tells the open's log entry why that
/// read never landed (#4729).
#[test]
fn reloading_a_raster_before_its_open_read_lands_records_why() {
    let dir = dir("log-reloaded-first");
    let (path, _) = saved_project(&dir);
    let mut s = window();
    let release = open_held(&mut s, &path);
    s.map_mut().layers.iter_mut().find_map(|l| l.raster.as_mut()).unwrap().reload().unwrap();
    let _ = release.send(());
    frames_until_landed(&mut s);
    let named = logged_dem(&s);
    assert_eq!(named.len(), 1, "{named:?}");
    let mark = named[0].incomplete.as_deref().unwrap_or_default();
    assert!(mark.starts_with("read after the project showed: not listed (") && mark.contains("reloaded"), "{mark}");
}

/// A landing that reports success with no recorded files keeps its mark and says why (#4729).
#[test]
fn a_landing_with_no_recorded_files_keeps_its_mark_with_why() {
    let dir = dir("log-empty-prints");
    let (path, _) = saved_project(&dir);
    let mut s = window();
    let release = open_held(&mut s, &path);
    let rl = s.map().layers.iter().find_map(|l| l.raster.as_ref()).unwrap();
    let empty = crate::project_log::LandedOpenInput::new(s.opened, rl.read_inputs_id().unwrap(), rl.path.clone().unwrap(), Ok(Vec::new()));
    s.landed_open_inputs.push(empty);
    s.apply_landed_open_inputs(false);
    let named = logged_dem(&s);
    assert_eq!(named.len(), 1, "{named:?}");
    let mark = named[0].incomplete.as_deref().unwrap_or_default();
    assert!(mark.starts_with("read after the project showed: not listed (") && mark.contains("no input file"), "{mark}");
    let _ = release.send(());
    frames_until_landed(&mut s);
}

/// Duplicating a map while two layers read the same file shares each read's id across the copies:
/// both copies of read 1 landing consume only read 1's slot, so the mark stays until read 2 settles
/// and read 2's failure is not discarded (#4729).
#[test]
fn a_duplicated_map_does_not_clear_the_mark_before_the_second_read_lands() {
    let dir = dir("log-dup-map");
    let path = saved_project_of_one_file_twice(&dir);
    let mut s = window();
    let release = open_held(&mut s, &path);
    let first_copy = synthetic_landing(&s, 0, 111);
    let first_orig = synthetic_landing(&s, 0, 111);
    let second_id = s.map().layers.iter().filter_map(|l| l.raster.as_ref()).nth(1).unwrap().read_inputs_id().unwrap();
    let second_path = first_copy.path().to_string();
    // Both copies of read 1 land before read 2 settles.
    s.landed_open_inputs.push(first_copy);
    s.landed_open_inputs.push(first_orig);
    s.apply_landed_open_inputs(false);
    let after_first = logged_dem(&s);
    assert!(after_first.iter().any(|i| i.incomplete.is_some()), "read 2 is still pending: {after_first:?}");
    // Now read 2 fails: its failure must still be recorded on the mark.
    s.landed_open_inputs.push(crate::project_log::LandedOpenInput::new(s.opened, second_id, second_path, Err("second read failed".into())));
    s.apply_landed_open_inputs(false);
    let named = logged_dem(&s);
    let marks: Vec<_> = named.iter().filter_map(|i| i.incomplete.as_deref()).collect();
    assert_eq!(marks, ["read after the project showed: not listed (second read failed)"], "{named:?}");
    let _ = release.send(());
    frames_until_all_landed(&mut s);
}

/// A still-loading layer copied from project A and pasted into project B (which defers the same
/// file) carries A's read id, so its generation-mismatch failure cannot corrupt B's entry (#4729).
#[test]
fn a_copied_layer_from_an_earlier_project_does_not_affect_the_next_opens_entry() {
    let dir_a = dir("log-clip-a");
    let (path_a, _) = saved_project(&dir_a);
    let mut s = window();
    let release_a = open_held(&mut s, &path_a);
    let copied = s.map().layers.iter().find(|l| l.raster.is_some()).unwrap().clone();
    // Re-open the same project (same deferred file path, new open generation and new read id).
    let release_b = open_held(&mut s, &path_a);
    s.map_mut().layers.push(copied);
    // Let the pasted layer from A fail on generation mismatch while B's read is still held.
    s.notice_landed_rasters();
    let held_b = logged_dem(&s);
    assert_eq!(
        held_b.iter().filter_map(|i| i.incomplete.as_deref()).collect::<Vec<_>>(),
        [crate::project_log::OPEN_READ_MARK],
        "pasted layer from A must not mark B's entry failed: {held_b:?}"
    );
    let _ = release_a.send(());
    release_b.send(()).unwrap();
    frames_until_all_landed(&mut s);
    let landed_b = logged_dem(&s);
    assert!(landed_b.len() == 1 && landed_b[0].incomplete.is_none() && landed_b[0].size.is_some(), "{landed_b:?}");
}

/// Two layers reading one file when the 100-item input list is already full count the omitted
/// fingerprint once, matching a waiting open (#4729).
#[test]
fn two_layers_reading_an_omitted_file_count_it_once() {
    let dir = dir("log-limit-dup-file");
    let mut builder = Session::new(Project::default());
    for i in 0..100 {
        let tif = dir.0.join(format!("r{i:03}.tif"));
        std::fs::write(&tif, geotiff::write(&dem(), 0).unwrap()).unwrap();
        builder.run("layer.addData", &json!({"path": tif})).unwrap();
    }
    let shared = dir.0.join("z_shared.tif");
    std::fs::write(&shared, geotiff::write(&dem(), 0).unwrap()).unwrap();
    builder.run("layer.addData", &json!({"path": shared})).unwrap();
    builder.run("layer.addData", &json!({"path": shared})).unwrap();
    let path = dir.0.join("project.rgis");
    builder.run("project.save", &json!({"path": path})).unwrap();

    let mut waiting = Session::new(Project::default());
    waiting.run("project.open", &json!({"path": path})).unwrap();
    let omitted = waiting.log.entries().filter(|e| e.command == "project.open").last().unwrap().inputs_omitted;

    let mut s = window();
    let release = open_held(&mut s, &path);
    release.send(()).unwrap();
    frames_until_all_landed(&mut s);
    let open = s.log.entries().filter(|e| e.command == "project.open").last().unwrap();
    assert_eq!(open.inputs_omitted, omitted);
    assert!(open.inputs.iter().all(|i| i.incomplete.is_none()));
}

/// A login-wrapped raster is downloaded rather than read as a plain local file, so opening a
/// project with one must not leave it stuck with the deferred-open mark (#4729).
#[test]
fn a_login_wrapped_raster_does_not_get_the_deferred_open_mark() {
    let bound =
        rustgis_data::login_address::bind("0123456789abcdef", "https://example.invalid", "https://example.invalid/dem.tif").unwrap();
    let mut rl = rustgis_map::raster::RasterLayer::from_path(dem(), bound.clone());
    rl.data = None;
    let mut project = Project::default();
    project.maps[0].add_raster("Remote DEM", rl);
    // Replace the saved plain URL with the bound login wrapper so openText exercises the wrapper path.
    let mut raw: serde_json::Value = serde_json::to_value(&project).unwrap();
    raw["maps"][0]["layers"][0]["raster"]["path"] = serde_json::Value::String(bound);
    let mut s = window();
    let res = s.run("project.openText", &json!({"text": serde_json::to_string(&raw).unwrap()}));
    assert!(res.is_ok(), "{res:?}");
    let open = s.log.entries().filter(|e| e.command == "project.openText").last().unwrap();
    assert!(
        open.inputs.iter().all(|i| i.incomplete.as_deref() != Some(crate::project_log::OPEN_READ_MARK)),
        "login-wrapped raster should not carry the local deferred-open mark: {:?}",
        open.inputs
    );
}

/// Two distinct raster files (`z_scene.tif` and `z_scene.tiff`) sharing a sidecar (`z_scene.wld`)
/// that sorts past the 100-item input limit count the shared sidecar once in `inputs_omitted`,
/// matching a waiting open (#4872).
#[test]
fn distinct_rasters_sharing_an_omitted_sidecar_count_it_once() {
    let dir = dir("log-limit-shared-sidecar");
    let mut builder = Session::new(Project::default());
    for i in 0..100 {
        let tif = dir.0.join(format!("r{i:03}.tif"));
        std::fs::write(&tif, geotiff::write(&dem(), 0).unwrap()).unwrap();
        builder.run("layer.addData", &json!({"path": tif})).unwrap();
    }
    // Two distinct GeoTIFF files (`z_scene.tif` and `z_scene.tiff`) sharing a world-file sidecar
    // (`z_scene.wld`), all sorting past the 100-item limit after `r000.tif`..`r099.tif`.
    let raw_tif = geotiff::write(&dem(), 0).unwrap();
    let tif = dir.0.join("z_scene.tif");
    let tiff = dir.0.join("z_scene.tiff");
    let wld = dir.0.join("z_scene.wld");
    std::fs::write(&tif, &raw_tif).unwrap();
    std::fs::write(&tiff, &raw_tif).unwrap();
    std::fs::write(&wld, "1.0\n0.0\n0.0\n-1.0\n0.5\n3.5\n").unwrap();
    builder.run("layer.addData", &json!({"path": tif})).unwrap();
    builder.run("layer.addData", &json!({"path": tiff})).unwrap();
    let path = dir.0.join("project.rgis");
    builder.run("project.save", &json!({"path": path})).unwrap();

    let mut waiting = Session::new(Project::default());
    waiting.run("project.open", &json!({"path": path})).unwrap();
    let omitted = waiting.log.entries().filter(|e| e.command == "project.open").last().unwrap().inputs_omitted;
    // 1 project + 100 r*.tif + z_scene.tif + z_scene.tiff + z_scene.wld = 104 distinct inputs -> 4 omitted.
    assert_eq!(omitted, 4, "premise: z_scene.wld is counted once in synchronous open");

    let mut s = window();
    let release = open_held(&mut s, &path);
    release.send(()).unwrap();
    frames_until_all_landed(&mut s);
    let open = s.log.entries().filter(|e| e.command == "project.open").last().unwrap();
    assert_eq!(open.inputs_omitted, omitted);
    assert!(open.inputs.iter().all(|i| i.incomplete.is_none()));
}

/// Reloading a pending deferred raster via `layer.reloadData` (which installs a freshly `relinked`
/// `RasterLayer`) settles the outgoing layer's pending `read_inputs` with `reloaded before it landed`
/// so the open's log mark records why it did not land (#4872).
#[test]
fn reloading_a_pending_raster_via_relinked_records_reason_in_open_log() {
    let dir = dir("log-reload-relinked");
    let (path, _) = saved_project(&dir);
    let mut s = window();
    let release = open_held(&mut s, &path);
    let id = s.map().layers.iter().find(|l| l.raster.is_some()).unwrap().id;
    s.run("layer.reloadData", &json!({"layer": id})).unwrap();
    let named = logged_dem(&s);
    let marks: Vec<_> = named.iter().filter_map(|i| i.incomplete.as_deref()).collect();
    assert_eq!(marks, ["read after the project showed: not listed (reloaded before it landed)"], "{named:?}");
    assert!(s.open_reads.is_empty() && s.open_read_seen.is_empty(), "settled open read leaves nothing pending");
    release.send(()).unwrap();
    frames_until_landed(&mut s);
}

/// A synchronous command (e.g. `layer.addData`) reading the same file while a project open's
/// deferred read is still pending must not suppress the open's own landed fingerprint (#4872).
#[test]
fn sync_command_on_same_file_during_pending_open_keeps_open_input() {
    let dir = dir("log-sync-same-file-during-pending-open");
    let (path, tif) = saved_project(&dir);
    let mut s = window();
    let release = open_held(&mut s, &path);
    assert!(s.open_read_seen.is_empty(), "an open within the 100-item limit holds no evicted-input set");
    s.run("layer.addData", &json!({"path": tif})).unwrap();
    assert!(s.open_read_seen.is_empty(), "a later command during a pending open must not seed open_read_seen");
    release.send(()).unwrap();
    frames_until_all_landed(&mut s);
    let open = s.log.entries().filter(|e| e.command == "project.open").last().unwrap();
    let named = logged_dem(&s);
    assert_eq!(open.inputs_omitted, 0);
    assert!(
        named.iter().any(|i| i.incomplete.is_none() && i.size.is_some()),
        "open entry must still record the landed raster's fingerprint: {named:?}"
    );
    assert!(named.iter().all(|i| i.incomplete.is_none()), "open mark must clear once landed: {named:?}");
    assert!(s.open_read_seen.is_empty());
}

/// Removing a pending deferred raster records `removed before it landed` in the open's log mark,
/// while removing one copy of a duplicated map keeps the shared read alive for the surviving copy
/// (#4872).
#[test]
fn removing_a_pending_raster_records_reason_and_preserves_shared_copy() {
    let dir = dir("log-remove-pending");
    let (path, _) = saved_project(&dir);
    let mut s = window();
    let release = open_held(&mut s, &path);
    let id = s.map().layers.iter().find(|l| l.raster.is_some()).unwrap().id;
    s.run("layer.remove", &json!({"layer": id})).unwrap();
    let named = logged_dem(&s);
    let marks: Vec<_> = named.iter().filter_map(|i| i.incomplete.as_deref()).collect();
    assert_eq!(marks, ["read after the project showed: not listed (removed before it landed)"], "{named:?}");
    assert!(s.open_reads.is_empty());
    release.send(()).unwrap();
    frames_until_all_landed(&mut s);

    // Undo brings the layer back with its read still to land: the open waits for it again, a Redo
    // settles it again, and once back it is listed as it lands (#5183).
    let mut s = window();
    let release = open_held(&mut s, &path);
    let marks = |s: &Session| logged_dem(s).iter().filter_map(|i| i.incomplete.clone()).collect::<Vec<_>>();
    let waiting = marks(&s);
    let id = s.map().layers.iter().find(|l| l.raster.is_some()).unwrap().id;
    s.run("layer.remove", &json!({"layer": id})).unwrap();
    let removed = marks(&s);
    assert_ne!(removed, waiting);
    for _ in 0..2 {
        s.undo();
        assert_eq!(marks(&s), waiting);
        s.redo();
        assert_eq!(marks(&s), removed);
    }
    s.undo();
    release.send(()).unwrap();
    frames_until_all_landed(&mut s);
    let named = logged_dem(&s);
    assert!(named.iter().any(|i| i.size.is_some()) && named.iter().all(|i| i.incomplete.is_none()), "{named:?}");
    assert!(s.open_reads.is_empty() && s.left_open_reads.is_empty());

    // Two layers of one file: a read that fails while the other's layer is off the map still marks
    // the file once Undo has brought that one back and it has landed.
    let twice = dir.0.join("twice.rgis");
    let mut whole = Session::new(Project::default());
    whole.run("project.open", &json!({"path": path})).unwrap();
    whole.run("layer.addData", &json!({"path": dir.0.join("dem.tif"), "name": "again"})).unwrap();
    whole.run("project.saveAs", &json!({"path": twice})).unwrap();
    let mut s = window();
    let release = open_held(&mut s, &twice);
    let reads: Vec<_> = s
        .map()
        .layers
        .iter()
        .filter_map(|l| Some((l.id, l.raster.as_ref()?.read_inputs_id()?, l.raster.as_ref()?.path.clone()?)))
        .collect();
    let [(first, ..), (_, other, file)] = reads.as_slice() else { panic!("two reads to land: {reads:?}") };
    s.run("layer.remove", &json!({"layer": first})).unwrap();
    let failed = crate::project_log::LandedOpenInput::new(s.opened, *other, file.clone(), Err("broken".to_string()));
    s.landed_open_inputs.push(failed);
    s.apply_landed_open_inputs(false);
    assert!(s.open_reads.is_empty());
    s.undo();
    release.send(()).unwrap();
    frames_until_all_landed(&mut s);
    assert_eq!(marks(&s), ["read after the project showed: not listed (broken)"]);

    // Duplicating a map shares the pending read id; removing one copy must not settle it while the
    // surviving copy still owns it.
    let mut s = window();
    let release = open_held(&mut s, &path);
    s.run("map.duplicate", &json!({})).unwrap();
    let id = s.map().layers.iter().find(|l| l.raster.is_some()).unwrap().id;
    s.run("layer.remove", &json!({"layer": id})).unwrap();
    assert!(!s.open_reads.is_empty(), "surviving copy still owns the pending read");
    release.send(()).unwrap();
    frames_until_all_landed(&mut s);
    let named = logged_dem(&s);
    assert!(named.iter().any(|i| i.incomplete.is_none() && i.size.is_some()), "{named:?}");
    assert!(named.iter().all(|i| i.incomplete.is_none()), "{named:?}");
}

/// A damaged GeoTIFF that fails after the project shows is left out of the map: one Warning notice
/// coded `dropped.unreadable-layer` with a Needs attention row; a clean file emits none (#4792).
#[test]
fn damaged_geotiff_failing_after_open_emits_unreadable_layer_warning() {
    use rustgis_data::diagnostics::Severity;
    use rustgis_data::loss::LossCode::DroppedUnreadableLayer;

    let dir = dir("damaged-unreadable");
    let (path, tif) = saved_project(&dir);
    let valid_bytes = std::fs::read(&tif).unwrap();

    // Clean input: no unreadable-layer notice, no Needs attention rows.
    let mut clean = window();
    clean.run("project.open", &json!({"path": path})).unwrap();
    frames_until_landed(&mut clean);
    clean.notice_landed_rasters();
    assert!(!clean.notices.iter().any(|n| n.loss() == Some(DroppedUnreadableLayer)), "{:?}", clean.notices);
    assert_eq!(clean.run("project.needsAttention", &Value::Null).unwrap(), json!([]));

    // Truncated GeoTIFF bytes fail after the project shows.
    std::fs::write(&tif, &valid_bytes[..16]).unwrap();
    let mut s = window();
    s.run("project.open", &json!({"path": path})).unwrap();
    frames_until_landed(&mut s);
    s.notice_landed_rasters();

    let rl = raster(&s);
    assert!(rl.drawing_grid().is_none() && rl.error.is_some(), "{:?}", rl.error);
    let coded: Vec<_> = s.notices.iter().filter(|n| n.loss() == Some(DroppedUnreadableLayer)).collect();
    assert_eq!(coded.len(), 1, "{:?}", s.notices);
    assert_eq!(coded[0].severity, Severity::Warning, "{coded:?}");
    assert!(!coded[0].error, "{coded:?}");
    assert!(coded[0].is_source_attention(), "{coded:?}");
    assert!(coded[0].text.starts_with("dem: couldn't be read: "), "{}", coded[0].text);
    let records: Vec<_> = s.diagnostics.records().into_iter().filter(|r| r.loss == Some(DroppedUnreadableLayer)).collect();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].severity, Severity::Warning, "{records:?}");
    let rows = s.run("project.needsAttention", &Value::Null).unwrap();
    assert_eq!(rows.as_array().map(Vec::len), Some(1), "{rows}");
}

/// A tiled preview whose overview is cancelled or fails still draws its tiles, so it keeps its
/// uncoded toast and emits no `dropped.unreadable-layer` notice; a clean overview emits neither (#4792).
#[test]
fn cancelled_or_failed_overview_that_still_draws_is_not_unreadable_layer() {
    use crate::render::rustgis_tiles::cog;
    use rustgis_data::diagnostics::Severity;
    use rustgis_data::loss::LossCode::DroppedUnreadableLayer;
    use rustgis_map::raster::RasterLayer;

    let dir = dir("overview-still-draws");
    let path = dir.0.join("preview.tif");
    let name = path.to_str().unwrap().to_string();
    let spec = rustgis_data::raster::cog::Example { size: 64, tile: 16, no_overviews: true, ..Default::default() };
    std::fs::write(&path, rustgis_data::raster::cog::example_with(&spec)).unwrap();
    let info = cog::info_blocking(&name).unwrap();
    let grid = cog::raster::display_grid(&name, &info, true).unwrap();

    // Clean overview landing: no failure notice, no unreadable-layer code.
    {
        let mut finish = None;
        let layer = RasterLayer::opening_tiled(name.clone(), grid.clone(), true, |done| finish = Some(done));
        let mut s = window();
        s.map_mut().add_raster("preview", layer);
        finish.unwrap()(Ok((grid.clone(), false)));
        s.notice_landed_rasters();
        assert!(!s.notices.iter().any(|n| n.text.contains("couldn't be read")), "{:?}", s.notices);
        assert!(!s.notices.iter().any(|n| n.loss() == Some(DroppedUnreadableLayer)), "{:?}", s.notices);
    }

    // Cancelled and failed overviews: still draw tiles, emit uncoded Error toast, no Needs attention row.
    for (cancel, expected) in [(true, "overview was cancelled"), (false, "test overview error")] {
        let mut finish = None;
        let layer = RasterLayer::opening_tiled(name.clone(), grid.clone(), true, |done| finish = Some(done));
        let mut s = window();
        let id = s.map_mut().add_raster("preview", layer);
        if cancel {
            s.map().layer(id).unwrap().raster.as_ref().unwrap().cancel_overview();
        }
        finish.unwrap()(Err("test overview error".into()));
        s.notice_landed_rasters();
        s.notice_landed_rasters();

        let rl = s.map().layer(id).unwrap().raster.as_ref().unwrap();
        assert!(rl.drawing_grid().is_some(), "cancel={cancel}: layer must still draw");
        assert!(!s.notices.iter().any(|n| n.loss() == Some(DroppedUnreadableLayer)), "cancel={cancel}: {:?}", s.notices);
        let failed: Vec<_> = s.notices.iter().filter(|n| n.text.contains("couldn't be read")).collect();
        assert_eq!(failed.len(), 1, "cancel={cancel}: {:?}", s.notices);
        assert_eq!(failed[0].loss(), None, "cancel={cancel}: {failed:?}");
        assert_eq!(failed[0].severity, Severity::Error, "cancel={cancel}: {failed:?}");
        assert!(failed[0].error && !failed[0].is_source_attention(), "cancel={cancel}: {failed:?}");
        assert!(failed[0].text.contains("couldn't be read in place") && failed[0].text.contains(expected), "{failed:?}");
        assert_eq!(s.run("project.needsAttention", &Value::Null).unwrap(), json!([]));
    }
    cog::forget_local_file(&name);
}

/// When a damaged GeoTIFF (left out) and a cancelled overview (still draws) fail in the same pass,
/// `notice_landed_pixels` emits two separate notices: one coded Warning for the left-out raster
/// (with its Needs attention row) and one uncoded Error toast for the drawable raster (#4792).
#[test]
fn mixed_unreadable_raster_and_cancelled_overview_emit_two_notices() {
    use crate::render::rustgis_tiles::cog;
    use rustgis_data::diagnostics::Severity;
    use rustgis_data::loss::LossCode::DroppedUnreadableLayer;
    use rustgis_map::raster::RasterLayer;

    let dir = dir("mixed-unreadable-batch");
    let (project_path, broken_tif) = saved_project(&dir);
    let valid_bytes = std::fs::read(&broken_tif).unwrap();
    std::fs::write(&broken_tif, &valid_bytes[..16]).unwrap();

    let preview_tif = dir.0.join("preview.tif");
    let preview_name = preview_tif.to_str().unwrap().to_string();
    let spec = rustgis_data::raster::cog::Example { size: 64, tile: 16, no_overviews: true, ..Default::default() };
    std::fs::write(&preview_tif, rustgis_data::raster::cog::example_with(&spec)).unwrap();
    let info = cog::info_blocking(&preview_name).unwrap();
    let grid = cog::raster::display_grid(&preview_name, &info, true).unwrap();

    let mut s = window();
    let release = open_held(&mut s, &project_path);
    let broken_id = s.map().layers.iter().find(|l| l.raster.is_some()).unwrap().id;
    let mut finish = None;
    let preview_layer = RasterLayer::opening_tiled(preview_name.clone(), grid, true, |done| finish = Some(done));
    let preview_id = s.map_mut().add_raster("preview", preview_layer);

    // Let the damaged GeoTIFF finish on its worker and settle its error without running
    // `notice_landed_rasters` yet, so both failures arrive in a single pass.
    release.send(()).unwrap();
    let deadline = web_time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let rl = s.map_mut().layer_mut(broken_id).unwrap().raster.as_mut().unwrap();
        rl.poll_preview_hold();
        if !rl.is_reading() {
            break;
        }
        assert!(web_time::Instant::now() < deadline, "damaged raster never landed");
        std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: wait for background read thread
    }
    s.map().layer(preview_id).unwrap().raster.as_ref().unwrap().cancel_overview();
    finish.unwrap()(Err("cancelled".into()));
    s.map_mut().layer_mut(preview_id).unwrap().raster.as_mut().unwrap().poll_preview_hold();

    let mark = s.notice_mark();
    s.notice_landed_rasters();
    let pass = s.notices_since(mark).to_vec();

    // Notice 1: dropped damaged GeoTIFF — Warning, coded, Needs attention (no toast).
    let coded: Vec<_> = pass.iter().filter(|n| n.loss() == Some(DroppedUnreadableLayer)).collect();
    assert_eq!(coded.len(), 1, "{pass:?}");
    assert_eq!(coded[0].severity, Severity::Warning, "{coded:?}");
    assert!(!coded[0].error && coded[0].is_source_attention(), "{coded:?}");
    assert!(coded[0].text.contains("dem: couldn't be read: ") && !coded[0].text.contains("in place"), "{coded:?}");
    assert!(!coded[0].text.contains("preview"), "{coded:?}");

    // Notice 2: cancelled overview that still draws — Error, uncoded, toast (not source-attention).
    let uncoded: Vec<_> = pass.iter().filter(|n| n.loss().is_none() && n.text.contains("couldn't be read")).collect();
    assert_eq!(uncoded.len(), 1, "{pass:?}");
    assert_eq!(uncoded[0].severity, Severity::Error, "{uncoded:?}");
    assert!(uncoded[0].error && !uncoded[0].is_source_attention(), "{uncoded:?}");
    assert!(uncoded[0].text.contains("preview: couldn't be read in place") && uncoded[0].text.contains("cancelled"), "{uncoded:?}");
    assert!(!uncoded[0].text.contains("dem"), "{uncoded:?}");

    // Only the left-out layer has a Needs attention row.
    let rows = s.run("project.needsAttention", &Value::Null).unwrap();
    let rows = rows.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["subject"], json!({"kind": "layer", "id": broken_id}));

    // Subsequent frames repeat neither notice.
    let after = s.notice_mark();
    s.notice_landed_rasters();
    assert!(!s.notices_since(after).iter().any(|n| n.text.contains("couldn't be read")), "{:?}", s.notices_since(after));

    cog::forget_local_file(&preview_name);
}
