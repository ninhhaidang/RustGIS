//! What exporting frames does with the frames it draws (#4600): a width, height, fps or speed
//! outside its range is refused, every export that fits the view into frames too small for the
//! map's farthest zoom says it shows only the middle of the view, once its file is written, and an
//! animation frame whose centre the projection can't place is refused.

use super::common::{new_session, world};
use rustgis_data::loss::LossCode;
use rustgis_engine::map::view::Keyframe;
use rustgis_engine::{Project, Session};
use rustgis_geom::Coord;
use serde_json::{Value, json};

/// A folder of its own for `name`'s files.
fn folder(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rustgis-frame-limits-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The texts of the notices since `mark` with the loss `code`.
fn said(s: &Session, mark: u64, code: LossCode) -> Vec<String> {
    s.notices_since(mark).iter().filter(|n| n.loss() == Some(code)).map(|n| n.text.clone()).collect()
}

/// The size of the first frame of a zip of PNG frames, and how many frames it has.
fn first_frame(zip: &std::path::Path) -> ((u32, u32), usize) {
    let frames = rustgis_data::zip::read(&std::fs::read(zip).unwrap()).unwrap();
    let png = rustgis_engine::render::decode_png(&frames.first().unwrap().1).unwrap();
    ((png.width(), png.height()), frames.len())
}

/// A width, height or fps outside its range, or one that isn't a number, is refused before
/// anything is drawn, naming the value given and the range, as `raster.stretch` refuses its values
/// (#4284); values inside the ranges, the ends and the defaults included, are drawn at that size.
/// A saved task that passes one gets the refusal too.
#[test]
fn an_animation_refuses_a_size_or_fps_outside_its_range() {
    let mut s = world();
    s.view_size = (1200.0, 720.0);
    s.run("map.goToXY", &json!({"lon": 10.0, "lat": 45.0, "scale": 20_000_000})).unwrap();
    s.run("animation.add", &Value::Null).unwrap();
    s.run("animation.add", &json!({"seconds": 1})).unwrap();
    let dir = folder("range");
    let zip = dir.join("a.zip");
    for (p, refused) in [
        (json!({"width": 2048, "height": 1200, "fps": 2}), "width 2048: Export Animation takes 64 to 1920 pixels"),
        (json!({"width": 640, "height": 1200}), "height 1200: Export Animation takes 64 to 1080 pixels"),
        (json!({"width": 10, "height": 10, "fps": 60}), "fps 60: Export Animation takes 1 to 30 frames a second"),
        (json!({"fps": 0.5}), "fps 0.5: Export Animation takes 1 to 30 frames a second"),
        (json!({"height": "tall"}), "height \"tall\": Export Animation takes 64 to 1080 pixels"),
    ] {
        let mut p = p;
        p["path"] = json!(zip);
        assert_eq!(s.run("animation.export", &p).unwrap_err(), refused, "{p}");
        assert!(!zip.exists(), "{p}: nothing is written");
    }
    for (p, size) in [
        (json!({"width": 640, "height": 400, "fps": 10}), (640, 400)),
        (json!({"width": 1920, "height": 64, "fps": 30}), (1920, 64)),
        (json!({"width": "64", "height": 1080, "fps": 1}), (64, 1080)),
        (json!({"width": null}), (640, 400)),
    ] {
        let mut p = p;
        p["path"] = json!(zip);
        s.run("animation.export", &p).unwrap_or_else(|e| panic!("{p}: {e}"));
        assert_eq!(first_frame(&zip).0, size, "{p}");
        std::fs::remove_file(&zip).unwrap();
    }
    // A task saved with a size that used to be clamped stops at that step with the refusal.
    let steps = json!([{"title": "Export", "command": "animation.export", "params": {"path": zip, "width": 2048}}]);
    s.run("task.new", &json!({"name": "Animate", "steps": steps})).unwrap();
    let e = s.run("task.run", &json!({"task": "Animate"})).unwrap_err();
    assert!(e.contains("width 2048: Export Animation takes 64 to 1920 pixels"), "{e}");
    assert!(!zip.exists());
    std::fs::remove_dir_all(dir).unwrap();
}

/// The time animation refuses a width, height or speed outside its range as the animation does,
/// before anything is drawn; values inside the ranges, the ends included, are drawn at that size.
#[test]
fn a_time_animation_refuses_a_size_or_speed_outside_its_range() {
    let mut s = world();
    s.view_size = (1200.0, 720.0);
    s.run("time.set", &json!({"dates": ["2001-01-01", "2001-02-01"], "date": "2001-01-01"})).unwrap();
    let dir = folder("time-range");
    let zip = dir.join("t.zip");
    for (mut p, refused) in [
        (json!({"width": 2048}), "width 2048: Export Time Animation takes 64 to 1920 pixels"),
        (json!({"width": 640, "height": 10}), "height 10: Export Time Animation takes 64 to 1080 pixels"),
        (json!({"height": "tall"}), "height \"tall\": Export Time Animation takes 64 to 1080 pixels"),
        (json!({"speed": 5}), "speed 5: Export Time Animation takes 16 to 60000 milliseconds a frame"),
        (json!({"speed": false}), "speed false: Export Time Animation takes 16 to 60000 milliseconds a frame"),
    ] {
        p["path"] = json!(zip);
        assert_eq!(s.run("time.export", &p).unwrap_err(), refused, "{p}");
        assert!(!zip.exists(), "{p}: nothing is written");
    }
    for (mut p, size) in [
        (json!({"width": 1920, "height": 64, "speed": 16}), (1920, 64)),
        (json!({"width": "64", "height": 1080, "speed": 60_000}), (64, 1080)),
        (json!({"width": null, "speed": null}), (640, 400)),
    ] {
        p["path"] = json!(zip);
        s.run("time.export", &p).unwrap_or_else(|e| panic!("{p}: {e}"));
        assert_eq!(first_frame(&zip).0, size, "{p}");
        std::fs::remove_file(&zip).unwrap();
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A turned view's GeoTIFF is drawn north up over the box around its frame, so what it leaves out
/// is measured on that box: nothing when the box holds the whole view though the turned frame
/// would not, and else the share of the box around the view. The PNG, drawn turned, is the frame.
#[test]
fn a_turned_views_geotiff_says_what_its_north_up_box_leaves_out() {
    let mut s = world();
    s.view_size = (720.0, 360.0);
    s.run("map.goToXY", &json!({"lon": 0.0, "lat": 0.0, "scale": 100_000_000})).unwrap();
    s.map_mut().camera.res = 96_000.0;
    let dir = folder("turned");
    let mut run = |bearing: f64, file: &str, (width, height): (u32, u32)| {
        s.map_mut().camera.set_bearing(bearing);
        let path = dir.join(file);
        let mark = s.notice_mark();
        s.run("share.exportMap", &json!({"path": path, "width": width, "height": height})).unwrap();
        let said = said(&s, mark, LossCode::DroppedViewExtent);
        said.into_iter().map(|t| t.replace(&path.display().to_string(), file)).collect::<Vec<_>>()
    };
    // 720 × 180 at the farthest zoom holds 83% of the view's height, but at 45° the box around it
    // holds the box around the view.
    assert!(run(45.0, "map.tif", (720, 180)).is_empty());
    let cut =
        "map can't zoom out far enough to fit the view into 720 × 180 points, so it shows only the middle of the view, 83% of its height";
    assert_eq!(run(45.0, "map.png", (720, 180)), [format!("map.png: the {cut}")]);
    assert_eq!(run(0.0, "map.tif", (720, 180)), [format!("map.tif: the {cut}")]);
    // A frame too small even so: the box around 360 × 180 is half the size of the one around the
    // view, at 160,000 for 96,000 map units a point.
    assert_eq!(
        run(45.0, "map.tif", (360, 180)),
        [
            "map.tif: the map can't zoom out far enough to fit the view into 360 × 180 points, so its north-up picture shows only the middle of the view, 83% of its width and 83% of its height"
        ]
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// The box a turned view's GeoTIFF is drawn over is rounded out to whole pixels, so what it leaves
/// out is measured on the box as written, at the DPI it is drawn at: 400 × 247 at 45° needs
/// 457.7 points of a box of 457.5, which is written 458 wide at 96 DPI and 457.9 at 100.
#[test]
fn a_turned_views_geotiff_is_measured_as_rounded_to_whole_pixels() {
    let mut s = world();
    s.view_size = (720.0, 360.0);
    s.run("map.goToXY", &json!({"lon": 0.0, "lat": 0.0, "scale": 100_000_000})).unwrap();
    s.map_mut().camera.set_bearing(45.0);
    let dir = folder("rounded");
    let mut run = |res: f64, dpi: u32| {
        s.map_mut().camera.res = res;
        let path = dir.join("map.tif");
        let mark = s.notice_mark();
        let r = s.run("share.exportMap", &json!({"path": path, "width": 400, "height": 247, "dpi": dpi})).unwrap();
        let said = said(&s, mark, LossCode::DroppedViewExtent);
        (r["width"].as_u64(), said.into_iter().map(|t| t.replace(&path.display().to_string(), "map.tif")).collect::<Vec<_>>())
    };
    assert_eq!(run(95_900.0, 96), (Some(458), Vec::new()));
    assert_eq!(run(95_900.0, 100), (Some(477), Vec::new()));
    // A view of 457.97 points fits the 458 written at 96 DPI, not the 457.92 at 100.
    assert_eq!(run(95_950.0, 96), (Some(458), Vec::new()));
    let cut = "map.tif: the map can't zoom out far enough to fit the view into 400 × 247 points, so its north-up picture shows only the middle of the view, 99% of its width and 99% of its height";
    assert_eq!(run(95_950.0, 100), (Some(477), vec![cut.to_string()]));
    std::fs::remove_dir_all(dir).unwrap();
}

/// The app draws an animation on a thread of its own (#4600): its progress counts the frames, the
/// frames are the map's as the export started, though the view moves before they are drawn, and
/// Cancel between frames leaves the file there before as it was, with no temporary file and the view
/// untouched. A centre the projection can't place is refused as it starts, before a frame is drawn.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_animation_drawn_on_another_thread_counts_its_frames_and_stops_on_cancel() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::exports::{export_land, export_start};
    let mut s = world();
    s.view_size = (640.0, 400.0);
    s.run("map.goToXY", &json!({"lon": 10.0, "lat": 45.0, "scale": 20_000_000})).unwrap();
    s.run("animation.add", &Value::Null).unwrap();
    s.run("map.goToXY", &json!({"lon": 2.0, "lat": 48.0, "scale": 4_000_000})).unwrap();
    s.run("animation.add", &json!({"seconds": 1})).unwrap();
    let dir = folder("thread");
    let (here, there) = (dir.join("here.zip"), dir.join("there.zip"));
    let params = |path: &std::path::Path| json!({"path": path, "fps": 4, "width": 96, "height": 64});
    s.run("animation.export", &params(&here)).unwrap();
    std::fs::write(&there, b"the file there before").unwrap();
    let camera = s.map().camera;
    // Cancelled at a look between its first frame and its last.
    let run = export_start(&mut s, "animation.export", &params(&there)).unwrap();
    let (started, control) = (run.started(), Control::cancelled_at_look(7));
    let drawing = control.clone();
    let wrote = std::thread::spawn(move || run.run(&drawing)).join().unwrap();
    let e = export_land(&mut s, started, wrote).unwrap_err();
    let (done, total) = control.progress().unwrap();
    assert!(e.contains("cancelled") && (1..5).contains(&done) && total == 5, "{e}: {done} of {total}");
    assert_eq!(std::fs::read(&there).unwrap(), b"the file there before");
    let files = || std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect::<Vec<_>>();
    assert_eq!(files().len(), 2, "no temporary file is left: {:?}", files());
    assert_eq!(s.map().camera, camera);
    // Run to its end, the view moved and the keyframes removed after it started.
    let run = export_start(&mut s, "animation.export", &params(&there)).unwrap();
    let (started, control) = (run.started(), Control::stoppable());
    s.run("map.goToXY", &json!({"lon": -60.0, "lat": -15.0, "scale": 9_000_000})).unwrap();
    s.run("animation.remove", &json!({"all": true})).unwrap();
    let moved = s.map().camera;
    let drawing = control.clone();
    let wrote = std::thread::spawn(move || run.run(&drawing)).join().unwrap();
    assert_eq!(control.progress(), Some((5, 5)));
    let mark = s.notice_mark();
    let r = export_land(&mut s, started, wrote).unwrap();
    assert_eq!(r["bytes"], json!(std::fs::metadata(&there).unwrap().len()));
    assert!(s.notices_since(mark).iter().any(|n| n.text == format!("Exported {}", there.display()) && !n.error));
    assert!(std::fs::read(&there).unwrap() == std::fs::read(&here).unwrap(), "the frames are those of the export run directly");
    assert_eq!(s.map().camera, moved);
    // Refused as it starts.
    s.run("map.projection", &json!({"type": "EPSG:26717"})).unwrap();
    let key = |lon: f64| Keyframe { center: Coord::new(lon, 40.0), scale: 5_000_000.0, seconds: 1.0, bearing: None, pitch: None };
    s.map_mut().animation = vec![key(-81.0), key(100.0)];
    let e = export_start(&mut s, "animation.export", &params(&there)).err().unwrap();
    assert!(e.contains("between keyframes 1 and 2 of 2"), "{e}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// What the frames leave out of the view is said of a file written: an export whose file can't be
/// written says only that.
#[test]
fn a_frame_export_that_cant_write_its_file_doesnt_say_what_it_left_out() {
    let mut s = world();
    s.view_size = (1200.0, 720.0);
    s.run("map.goToXY", &json!({"lon": 0.0, "lat": 0.0, "scale": 500_000_000})).unwrap();
    s.run("time.set", &json!({"dates": ["2001-01-01", "2001-02-01"], "date": "2001-01-01"})).unwrap();
    s.run("animation.add", &Value::Null).unwrap();
    s.run("animation.add", &json!({"seconds": 0.2})).unwrap();
    let dir = folder("unwritten");
    for (command, file) in [
        ("time.export", "a.zip"),
        ("animation.export", "a.zip"),
        ("map.exportOrbit", "a.zip"),
        ("share.exportMap", "a.png"),
        ("share.exportMap", "a.tif"),
    ] {
        let mut p = json!({"path": dir.join("missing").join(file), "width": 640, "height": 400});
        if command == "map.exportOrbit" {
            p["frames"] = json!(2);
        }
        let mark = s.notice_mark();
        s.run(command, &p).unwrap_err();
        assert_eq!(said(&s, mark, LossCode::DroppedViewExtent), [""; 0], "{command} {file}");
        p["path"] = json!(dir.join(file));
        s.run(command, &p).unwrap();
        assert_eq!(said(&s, mark, LossCode::DroppedViewExtent).len(), 1, "{command} {file}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Export Map (a PNG or a GeoTIFF), Export Orbit and the time animation, like the animation, fit
/// the view into a frame by zooming out; past the map's farthest zoom the frame holds only the
/// middle of the view, and each says so under `dropped.view-extent`, with how much of the view it
/// holds. A frame the view's own size says nothing.
#[test]
fn every_frame_export_says_when_it_shows_only_the_middle_of_the_view() {
    let mut s = world();
    s.view_size = (1200.0, 720.0);
    s.run("map.goToXY", &json!({"lon": 0.0, "lat": 0.0, "scale": 500_000_000})).unwrap();
    let dir = folder("cut");
    let run = |s: &mut Session, cmd: &str, p: Value| {
        let mark = s.notice_mark();
        s.run(cmd, &p).unwrap_or_else(|e| panic!("{cmd}: {e}"));
        said(s, mark, LossCode::DroppedViewExtent)
    };
    let png = dir.join("map.png");
    assert_eq!(
        run(&mut s, "share.exportMap", json!({"path": png, "width": 640, "height": 400})),
        [format!(
            "{}: the map can't zoom out far enough to fit the view into 640 × 400 points, so it shows only the middle of the view, 60% of its width and 63% of its height",
            png.display()
        )]
    );
    assert!(run(&mut s, "share.exportMap", json!({"path": png, "width": 1200, "height": 720})).is_empty());
    // As a GeoTIFF, placed on the ground, the same.
    let tif = dir.join("map.tif");
    assert_eq!(
        run(&mut s, "share.exportMap", json!({"path": tif, "width": 640, "height": 400})),
        [format!(
            "{}: the map can't zoom out far enough to fit the view into 640 × 400 points, so it shows only the middle of the view, 60% of its width and 63% of its height",
            tif.display()
        )]
    );
    let orbit = dir.join("orbit.zip");
    assert_eq!(
        run(&mut s, "map.exportOrbit", json!({"path": orbit, "frames": 2, "width": 640, "height": 400})),
        [
            "The orbit: the map can't zoom out far enough to fit the view into 640 × 400 frames, so they show only the middle of the view, 60% of its width and 63% of its height"
        ]
    );
    assert!(run(&mut s, "map.exportOrbit", json!({"path": orbit, "frames": 2, "width": 1200, "height": 720})).is_empty());
    s.run("time.set", &json!({"dates": ["2001-01-01", "2001-02-01"], "date": "2001-01-01"})).unwrap();
    let time = dir.join("time.zip");
    assert_eq!(
        run(&mut s, "time.export", json!({"path": time, "width": 640, "height": 400})),
        [
            "The time animation: the map can't zoom out far enough to fit the view into 640 × 400 frames, so they show only the middle of the view, 60% of its width and 63% of its height"
        ]
    );
    assert!(run(&mut s, "time.export", json!({"path": time, "width": 1200, "height": 720})).is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

/// A frame between two keyframes whose centre the map's projection can't place ends the export
/// with an error naming the pair, and writes nothing; it was drawn at the last centre placed.
#[test]
fn an_animation_frame_the_projection_cant_place_is_refused() {
    let mut s = world();
    s.view_size = (640.0, 400.0);
    // UTM zone 17N (NAD27) holds a band of longitudes round 81° W, not the far side of the world.
    s.run("map.projection", &json!({"type": "EPSG:26717"})).unwrap();
    let key = |lon: f64, seconds: f64| Keyframe { center: Coord::new(lon, 40.0), scale: 5_000_000.0, seconds, bearing: None, pitch: None };
    s.map_mut().animation = vec![key(-81.0, 2.0), key(-80.0, 1.0), key(100.0, 1.0)];
    let dir = folder("unplaced");
    let zip = dir.join("a.zip");
    let e = s.run("animation.export", &json!({"path": zip, "fps": 4, "width": 160, "height": 100})).unwrap_err();
    assert!(e.contains("between keyframes 2 and 3 of 3 (animation.remove's indexes 1 and 2)"), "{e}");
    assert!(!zip.exists(), "nothing is written");
    // One set where the projection can't place it is named itself.
    s.map_mut().animation.rotate_right(1);
    let e = s.run("animation.export", &json!({"path": zip, "fps": 4, "width": 160, "height": 100})).unwrap_err();
    assert!(e.contains("at keyframe 1 of 3 (animation.remove's index 0)"), "{e}");
    s.map_mut().animation.rotate_left(1);
    // Keyframes it places throughout are drawn as before.
    s.map_mut().animation.truncate(2);
    s.run("animation.export", &json!({"path": zip, "fps": 4, "width": 160, "height": 100})).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

/// What the frames' reads of a layer read in place couldn't give is said once as the export ends,
/// though they are drawn from a copy of the map, run here or on another thread; a layer whose
/// values all read says nothing.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_animation_says_what_its_frames_reads_lost() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    use rustgis_engine::cmd::exports::{export_land, export_start};
    rustgis_data::source::shp::use_temporary_index_dir();
    let dir = folder("reads");
    for (name, bad) in [("permits", true), ("clean", false)] {
        let mut ds = Dataset::new(name, GeometryType::Point, vec![Field::new("issued", FieldType::Date)]);
        for (i, day) in ["2026-03-05", "1999-12-31"].into_iter().enumerate() {
            ds.push(Some(Geometry::Point(Coord::new(i as f64, 1.0))), vec![V::parse(day, FieldType::Date)]);
        }
        let shp = dir.join(format!("{name}.shp"));
        rustgis_data::io::write_path(&ds, &shp).unwrap();
        if bad {
            let dbf = shp.with_extension("dbf");
            let mut table = std::fs::read(&dbf).unwrap();
            let at = table.windows(8).position(|w| w == b"19991231").unwrap();
            table[at..at + 8].copy_from_slice(b"20260230");
            std::fs::write(&dbf, table).unwrap();
        }
        for thread in [false, true] {
            let mut s = new_session(Project::default());
            s.view_size = (640.0, 400.0);
            s.run("layer.addData", &json!({"path": shp, "stream": true})).unwrap();
            s.run("map.goToXY", &json!({"lon": 0.5, "lat": 1.0, "scale": 2_000_000})).unwrap();
            s.run("animation.add", &Value::Null).unwrap();
            s.run("animation.add", &json!({"seconds": 1})).unwrap();
            let p = json!({"path": dir.join(format!("{name}.zip")), "fps": 2, "width": 160, "height": 100});
            let mark = s.notice_mark();
            if thread {
                let run = export_start(&mut s, "animation.export", &p).unwrap();
                let started = run.started();
                let wrote = std::thread::spawn(move || run.run(&rustgis_analysis::control::Control::new())).join().unwrap();
                // A command run meanwhile keeps none of it from being said.
                s.run("map.goToXY", &json!({"lon": 60.0, "lat": 40.0, "scale": 2_000_000})).unwrap();
                export_land(&mut s, started, wrote).unwrap();
            } else {
                s.run("animation.export", &p).unwrap();
            }
            let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("date")).collect();
            let lost = "permits: some values in its date fields aren't dates and show as empty (Load All Features counts them all); so far, 1 value isn't a date and was read as empty, in 'issued'";
            assert_eq!(said, if bad { vec![lost.to_string()] } else { Vec::new() }, "{name}, on a thread: {thread}");
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A number a streamed view cannot read gets a number-specific lead-in, not the date lead-in used
/// before `Batch::unread_dates` also counted number fields (#5552).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_view_says_unread_numbers_are_numbers() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    rustgis_data::source::shp::use_temporary_index_dir();
    let dir = folder("unread-number-notice");
    let shp = dir.join("areas.shp");
    let mut ds = Dataset::new("areas", GeometryType::Point, vec![Field::new("ha", FieldType::Double)]);
    ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![V::Float(1_234_560.0)]);
    rustgis_data::io::write_path(&ds, &shp).unwrap();

    let mut clean = new_session(Project::default());
    clean.run("layer.addData", &json!({"path": shp, "stream": true})).unwrap();
    let clean_mark = clean.notice_mark();
    clean.map_mut().sync_sources(&rustgis_geom::Extent::new(-1.0, -1.0, 1.0, 1.0), 1000.0, true);
    clean.notice_landed_rasters();
    assert!(clean.notices_since(clean_mark).iter().all(|notice| !notice.text.contains("isn't a number")));
    drop(clean);

    let dbf = shp.with_extension("dbf");
    let mut table = std::fs::read(&dbf).unwrap();
    let at = table.windows(7).position(|w| w == b"1234560").unwrap();
    table[at..at + 7].copy_from_slice(b"    12a");
    std::fs::write(&dbf, table).unwrap();

    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": shp, "stream": true})).unwrap();
    let mark = s.notice_mark();
    s.map_mut().sync_sources(&rustgis_geom::Extent::new(-1.0, -1.0, 1.0, 1.0), 1000.0, true);
    s.notice_landed_rasters();
    let said: Vec<_> = s
        .notices_since(mark)
        .iter()
        .filter(|notice| notice.text.contains("isn't a number"))
        .map(|notice| (notice.text.as_str(), notice.loss()))
        .collect();
    assert_eq!(
        said,
        [(
            "areas: some values in its number fields aren't numbers and show as empty (Load All Features counts them all); so far, 1 value isn't a number and was read as empty, in 'ha'",
            Some(LossCode::DroppedValue),
        )]
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// A number a streamed view rounds is said as a number, not as a date-time with digits past the
/// microsecond, which `Batch::rounded_dates` counts too. One the field holds says nothing.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_view_says_rounded_numbers_are_numbers() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    let dir = folder("rounded-number-notice");
    let mut ds = Dataset::new("areas", GeometryType::Point, vec![Field::new("ha", FieldType::Integer)]);
    ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![V::Int(1)]);
    let lost = "areas: so far, 1 number was rounded to the nearest decimal number, changing digits before the point, as a decimal field doesn't keep more than 15 or 16 digits, in 'big' (Load All Features counts them all)";
    // A NUMERIC column is read as a decimal field, which holds 2^53 but not 2^53 + 1.
    for (folder, big, expected) in
        [("clean", 9_007_199_254_740_992_i64, vec![]), ("lossy", 9_007_199_254_740_993, vec![(lost, Some(LossCode::ChangedRounded))])]
    {
        std::fs::create_dir(dir.join(folder)).unwrap();
        let path = dir.join(folder).join("areas.gpkg");
        rustgis_data::io::write_path(&ds, &path).unwrap();
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch(&format!("ALTER TABLE areas ADD COLUMN big NUMERIC DEFAULT {big}")).unwrap();
        drop(c);

        let mut s = new_session(Project::default());
        s.run("layer.addData", &json!({"path": path, "stream": true})).unwrap();
        let mark = s.notice_mark();
        s.map_mut().sync_sources(&rustgis_geom::Extent::new(-1.0, -1.0, 1.0, 1.0), 1000.0, true);
        s.notice_landed_rasters();
        let said: Vec<_> = s
            .notices_since(mark)
            .iter()
            .filter(|notice| notice.text.contains("rounded"))
            .map(|notice| (notice.text.as_str(), notice.loss()))
            .collect();
        assert_eq!(said, expected, "{folder}");
        // The session ends here, closing the file: Windows can't remove one still open.
    }
    std::fs::remove_dir_all(dir).unwrap();
}
