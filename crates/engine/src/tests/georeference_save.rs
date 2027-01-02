//! `raster.georeference` with `name` and `path` on a fitted scan, and `cog` (#6172): one job makes the georeferenced layer and
//! writes its file, a cloud-optimised GeoTIFF or a plain one.

use super::*;

const POINTS: &str = "[[0, 0, 10, 22], [40, 0, 14, 22], [0, 20, 10, 20], [40, 20, 14, 20]]";

/// A session with the scan "portrait" fitted to its points (kept: it still reads its file), and a folder to write in.
fn fitted() -> (Session, std::path::PathBuf) {
    let mut s = Session::new(Project::default());
    super::move_scan::add_scan(&mut s, 1);
    let points: Value = serde_json::from_str(POINTS).unwrap();
    s.run("raster.georeference", &json!({"layer": "portrait", "transform": "affine", "points": points, "keepSource": true})).unwrap();
    assert!(s.map().layer_by_name("portrait").unwrap().raster.as_ref().unwrap().georef.is_some());
    (s, output_dir())
}

fn output_dir() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rustgis-georef-save-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn asked(name: &str, path: &std::path::Path) -> Value {
    json!({"layer": "portrait", "transform": "affine", "points": serde_json::from_str::<Value>(POINTS).unwrap(), "name": name, "path": path.display().to_string()})
}

fn listing(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

fn bits(r: &rustgis_data::raster::Raster) -> Vec<u32> {
    r.bands.iter().flat_map(|b| b.data.iter().map(|v| v.to_bits())).collect()
}

/// Runs the job as the pane, the Assistant and MCP do: made on a thread, landed by the command.
#[cfg(not(target_arch = "wasm32"))]
fn ahead(s: &mut Session, p: &Value) -> Result<Value, String> {
    let read = crate::cmd::reads::read_ahead(s, "raster.georeference", p)?.run(&rustgis_analysis::control::Control::new())?;
    crate::cmd::reads::read_land(s, read)
}

/// Runs `body` and removes `dir` after it, a failed assertion included.
fn clean_after(dir: &std::path::Path, body: impl FnOnce()) {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body));
    let _ = std::fs::remove_dir_all(dir);
    if let Err(e) = outcome {
        std::panic::resume_unwind(e);
    }
}

fn untouched(s: &Session, layers: usize) {
    assert_eq!(s.map().layers.len(), layers, "no layer was added");
    assert!(s.map().layer_by_name("portrait").unwrap().raster.as_ref().unwrap().georef.is_some(), "the scan keeps its fit");
}

/// One job makes the layer and writes the file: it is staged on the thread, put in place as the layer lands, once.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_fitted_scan_makes_its_layer_and_writes_its_file_in_one_job() {
    let (mut s, dir) = fitted();
    clean_after(&dir, || {
        let file = dir.join("saved.tif");
        std::fs::write(&file, b"earlier").unwrap();
        let p = asked("saved", &file);
        let scan_before = s.map().layer_by_name("portrait").unwrap().raster.clone().unwrap();
        let layers = s.map().layers.len();
        let made = crate::cmd::imagery::made::count();
        let read = crate::cmd::reads::read_ahead(&mut s, "raster.georeference", &p)
            .unwrap()
            .run(&rustgis_analysis::control::Control::new())
            .unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"earlier", "put in place as the layer lands, not before");
        assert!(listing(&dir).iter().any(|n| n.starts_with(".saved.tif.") && n.ends_with(".tmp")), "staged beside it: {:?}", listing(&dir));
        let there = crate::cmd::reads::read_land(&mut s, read).unwrap();
        assert_eq!(crate::cmd::imagery::made::count() - made, 1, "the landing took the warp made ahead");
        assert_eq!(listing(&dir), ["saved.tif"]);
        assert!(rustgis_data::raster::read_path(&file).is_ok(), "the file that was there is replaced by the layer's");
        assert_eq!(there["path"], json!(file.display().to_string()));
        assert!(there["cog"].is_object(), "a cloud-optimised file by default: {there}");
        assert!(there["rmse"]["pixels"].is_number() && there["residuals"].is_array(), "the fit's error is answered: {there}");
        let layer = s.map().layer_by_name("saved").unwrap().raster.as_ref().unwrap();
        assert_eq!(layer.path.as_deref(), Some(file.display().to_string().as_str()), "the file is the layer's source");
        assert!(layer.georef.is_none(), "a layer of its own, not a kept scan");
        let now = s.map().layer_by_name("portrait").unwrap().raster.clone().unwrap();
        assert!(now.georef.is_some());
        assert!(
            std::sync::Arc::ptr_eq(
                &now.preview_ok("test fixture").cloned().unwrap(),
                &scan_before.preview_ok("test fixture").cloned().unwrap()
            ),
            "its pixels are the same"
        );
        // One undo step takes the layer away: the file stays, the scan is as it was.
        assert!(s.undo());
        assert!(s.map().layer_by_name("saved").is_none());
        assert_eq!(s.map().layers.len(), layers);
        assert!(file.exists());
        assert!(s.map().layer_by_name("portrait").unwrap().raster.as_ref().unwrap().georef.is_some());
        assert!(s.redo());
        assert!(s.map().layer_by_name("saved").is_some());
    });
}

/// `cog` false writes a plain GeoTIFF; true, or none, a cloud-optimised one. Both hold the same pixels, here and ahead.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn cog_chooses_between_a_cloud_optimised_and_a_plain_geotiff() {
    let (mut s, dir) = fitted();
    clean_after(&dir, || {
        let mut files = Vec::new();
        for (tag, cog, inline) in [
            ("cog_ahead", None, false),
            ("plain_ahead", Some(false), false),
            ("cog_inline", Some(true), true),
            ("plain_inline", Some(false), true),
        ] {
            let file = dir.join(format!("{tag}.tif"));
            let mut p = asked(tag, &file);
            if let Some(cog) = cog {
                p["cog"] = json!(cog);
            }
            let answer = if inline { s.run("raster.georeference", &p).unwrap() } else { ahead(&mut s, &p).unwrap() };
            let plain = cog == Some(false);
            assert_eq!(answer["cog"].is_object(), !plain, "{tag}: {answer}");
            assert!(answer["cog"].is_null() == plain, "{tag}: a plain file has no cog report: {answer}");
            files.push((tag, plain, rustgis_data::raster::read_path(&file).unwrap()));
        }
        assert_eq!(listing(&dir).len(), 4, "{:?}", listing(&dir));
        let first = bits(&files[0].2);
        for (tag, _, r) in &files {
            assert_eq!(bits(r), first, "{tag}: the same pixels");
            assert_eq!((r.width, r.height), (files[0].2.width, files[0].2.height), "{tag}");
        }
        // A plain file and a COG of the same pixels are different encodings, so their sizes differ (that a COG holds
        // overviews is the COG writer's own test).
        let size = |t: &str| std::fs::metadata(dir.join(format!("{t}.tif"))).unwrap().len();
        assert_ne!(size("plain_ahead"), size("cog_ahead"), "two different encodings");
        assert_eq!(size("plain_ahead"), size("plain_inline"), "ahead and inline write the same plain file");
        assert_eq!(size("cog_ahead"), size("cog_inline"), "and the same COG");
    });
}

/// What can't be done is refused as the read starts and as the command runs, in the same words, with the scan untouched and
/// nothing written.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn what_cant_be_saved_is_refused_the_same_ahead_and_here_and_leaves_nothing() {
    let (mut s, dir) = fitted();
    clean_after(&dir, || {
        let file = dir.join("never.tif");
        let layers = s.map().layers.len();
        let mut cases: Vec<(&str, Value)> = Vec::new();
        for cog in [json!("yes"), json!(1), json!([])] {
            let mut p = asked("x", &file);
            p["cog"] = cog.clone();
            cases.push(("cog is not true or false", p));
        }
        let mut p = asked("x", &file);
        p.as_object_mut().unwrap().remove("path");
        p["cog"] = json!(false);
        cases.push(("cog without a path", p));
        let mut p = asked("x", &dir.join("never.txt"));
        p["cog"] = json!(true);
        cases.push(("path is not a tif", p));
        let mut p = asked("x", &file);
        p["keepSource"] = json!(true);
        cases.push(("keepSource with a path", p));
        for name in [json!(""), json!("  ")] {
            let mut p = asked("x", &file);
            p["name"] = name;
            cases.push(("a blank name with a path", p));
        }
        let mut p = asked("x", &file);
        p.as_object_mut().unwrap().remove("name");
        cases.push(("a path with no name", p));
        for (what, p) in cases {
            let here = s.run("raster.georeference", &p).unwrap_err();
            let started = crate::cmd::reads::read_ahead(&mut s, "raster.georeference", &p).err();
            assert_eq!(started.as_deref(), Some(here.as_str()), "{what}");
            assert!(listing(&dir).is_empty(), "{what}: {:?}", listing(&dir));
            untouched(&s, layers);
        }
        // `cog` has a meaning only with a path and a transform: its refusals name it.
        let mut p = asked("x", &file);
        p["cog"] = json!("yes");
        assert!(s.run("raster.georeference", &p).unwrap_err().contains("cog"));
        p["cog"] = json!(true);
        p.as_object_mut().unwrap().remove("path");
        assert!(s.run("raster.georeference", &p).unwrap_err().contains("cog"));
    });
}

/// A failure leaves no layer and no file: a missing folder, a destination that became a folder, a Cancel, a scan whose pixels
/// were replaced while the job ran.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_job_that_fails_or_is_cancelled_leaves_no_layer_and_no_file() {
    use rustgis_analysis::control::Control;
    let (mut s, dir) = fitted();
    clean_after(&dir, || {
        let layers = s.map().layers.len();
        // A folder that isn't there: said with where, nothing added, here and ahead.
        let missing = dir.join("nowhere").join("x.tif");
        for cog in [true, false] {
            let mut p = asked("lost", &missing);
            p["cog"] = json!(cog);
            let said = ahead(&mut s, &p).unwrap_err();
            assert!(said.contains("x.tif"), "cog {cog}: {said}");
            let here = s.run("raster.georeference", &p).unwrap_err();
            assert!(here.contains("x.tif"), "cog {cog}: {here}");
            untouched(&s, layers);
            assert!(listing(&dir).is_empty(), "{:?}", listing(&dir));
        }
        // Cancelled before it starts: nothing, for either writer.
        for cog in [true, false] {
            let file = dir.join("cancelled.tif");
            let mut p = asked("cancelled", &file);
            p["cog"] = json!(cog);
            let run = crate::cmd::reads::read_ahead(&mut s, "raster.georeference", &p).unwrap();
            let control = Control::new();
            control.cancel();
            assert!(run.run(&control).is_err());
            untouched(&s, layers);
            assert!(listing(&dir).is_empty(), "cog {cog}: {:?}", listing(&dir));
        }
        // Made but never landed: the staged file goes with it.
        let file = dir.join("dropped.tif");
        let mut p = asked("dropped", &file);
        p["cog"] = json!(false);
        let read = crate::cmd::reads::read_ahead(&mut s, "raster.georeference", &p).unwrap().run(&Control::new()).unwrap();
        assert!(listing(&dir).iter().any(|n| n.ends_with(".tmp")), "{:?}", listing(&dir));
        drop(read);
        assert!(listing(&dir).is_empty(), "{:?}", listing(&dir));
        // The destination turned into a folder while the file waited.
        let file = dir.join("blocked.tif");
        let mut p = asked("blocked", &file);
        p["cog"] = json!(false);
        let read = crate::cmd::reads::read_ahead(&mut s, "raster.georeference", &p).unwrap().run(&Control::new()).unwrap();
        std::fs::create_dir(&file).unwrap();
        let said = crate::cmd::reads::read_land(&mut s, read).unwrap_err();
        assert!(said.contains("blocked.tif"), "{said}");
        untouched(&s, layers);
        assert_eq!(listing(&dir), ["blocked.tif"], "the folder, and no staged file beside it");
        std::fs::remove_dir(&file).unwrap();
        // A sidecar that appeared while the file waited would override it: nothing is put in place (#6402).
        for cog in [true, false] {
            let file = dir.join("late.tif");
            let mut p = asked("late", &file);
            p["cog"] = json!(cog);
            let read = crate::cmd::reads::read_ahead(&mut s, "raster.georeference", &p).unwrap().run(&Control::new()).unwrap();
            let sidecar = dir.join("late.tif.aux.xml");
            std::fs::write(&sidecar, "<PAMDataset/>").unwrap();
            let said = crate::cmd::reads::read_land(&mut s, read).unwrap_err();
            assert!(said.contains(".aux.xml sidecar"), "{said}");
            untouched(&s, layers);
            assert_eq!(listing(&dir), ["late.tif.aux.xml"], "cog {cog}: the sidecar, and no file");
            std::fs::remove_file(&sidecar).unwrap();
        }
        // The scan's pixels replaced while the job ran: said, and nothing is put in place.
        let file = dir.join("stale.tif");
        let p = asked("stale", &file);
        let read = crate::cmd::reads::read_ahead(&mut s, "raster.georeference", &p).unwrap().run(&Control::new()).unwrap();
        let id = s.map().layer_by_name("portrait").unwrap().id;
        let held = s.map().layer(id).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
        let mut raised = (*held).clone();
        raised.bands.iter_mut().for_each(|b| b.data.iter_mut().for_each(|v| *v += 1000.0));
        s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().data =
            Some(rustgis_data::raster::LayerPixels::new(std::sync::Arc::new(raised)));
        let said = crate::cmd::reads::read_land(&mut s, read).unwrap_err();
        assert!(said.contains("the layer changed while the warp ran"), "{said}");
        assert!(listing(&dir).is_empty(), "{:?}", listing(&dir));
        assert!(s.map().layer_by_name("stale").is_none());
    });
}

/// What worked before is as it was: a raster that isn't fitted writes a cloud-optimised file with a name; `path` alone on a
/// fitted scan, and `cog` with it, are still refused.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_scan_not_yet_fitted_still_writes_a_cloud_optimised_file_and_a_path_alone_is_still_refused() {
    let mut s = Session::new(Project::default());
    super::move_scan::add_scan(&mut s, 1);
    let dir = std::env::temp_dir().join(format!("rustgis-georef-save-plain-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    clean_after(&dir, || {
        let file = dir.join("first.tif");
        let answer = ahead(&mut s, &asked("first", &file)).unwrap();
        assert!(answer["cog"].is_object(), "{answer}");
        let plain = dir.join("second.tif");
        let mut p = asked("second", &plain);
        p["cog"] = json!(false);
        assert!(ahead(&mut s, &p).unwrap()["cog"].is_null());
        assert!(rustgis_data::raster::read_path(&plain).is_ok());
        // Placing a scan by points, with no transform, writes no file: `cog` there is refused, not passed over.
        let placed = json!({"layer": "portrait", "points": [[0, 0, 10.0, 22.0], [40, 20, 14.0, 20.0]], "cog": true});
        let e = s.run("raster.georeference", &placed).unwrap_err();
        assert!(e.contains("cog goes with a transform"), "{e}");
        assert_eq!(crate::cmd::reads::read_ahead(&mut s, "raster.georeference", &placed).err().as_deref(), Some(e.as_str()));
    });
    let (mut s, dir) = fitted();
    clean_after(&dir, || {
        let mut p = asked("x", &dir.join("a.tif"));
        p.as_object_mut().unwrap().remove("name");
        let e = s.run("raster.georeference", &p).unwrap_err();
        assert!(e.contains("fitted to its control points"), "{e}");
    });
}

/// The file written can't be the file the scan is fitted from: its own file would be replaced by the warp and a fit made again
/// would read the warp. A `.tif` name that is a link to the scan's file is that file: the writer follows links.
#[cfg(all(unix, not(target_arch = "wasm32")))]
#[test]
fn the_file_written_is_never_the_file_the_scan_is_fitted_from() {
    let dir = std::env::temp_dir().join(format!("rustgis-georef-save-own-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    clean_after(&dir, || {
        let own = dir.join("scan.png");
        image::RgbImage::from_fn(40, 20, |x, y| image::Rgb([x as u8 * 6, y as u8 * 10, 0])).save(&own).unwrap();
        let link = dir.join("link.tif");
        std::os::unix::fs::symlink(&own, &link).unwrap();
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path": own.display().to_string(), "name": "portrait"})).unwrap();
        let points: Value = serde_json::from_str(POINTS).unwrap();
        s.run("raster.georeference", &json!({"layer": "portrait", "transform": "affine", "points": points, "keepSource": true})).unwrap();
        let before = std::fs::read(&own).unwrap();
        let layers = s.map().layers.len();
        // The link, and the same link named another way.
        for path in [link.clone(), dir.join(".").join("link.tif")] {
            for cog in [true, false] {
                let mut p = asked("copy", &path);
                p["cog"] = json!(cog);
                let here = s.run("raster.georeference", &p).unwrap_err();
                assert!(here.contains("is the source of layer 'portrait'"), "{here}");
                let started = crate::cmd::reads::read_ahead(&mut s, "raster.georeference", &p).err();
                assert_eq!(started.as_deref(), Some(here.as_str()));
                assert_eq!(std::fs::read(&own).unwrap(), before, "the scan's file is as it was");
                assert_eq!(listing(&dir), ["link.tif", "scan.png"], "nothing staged beside it");
                untouched(&s, layers);
            }
        }
        // Another file beside it is written as before.
        let other = dir.join("copy.tif");
        assert!(ahead(&mut s, &asked("copy", &other)).is_ok());
        assert_eq!(std::fs::read(&own).unwrap(), before);
        // A scan whose source is named as a file address (a hand-edited project) is the same file.
        let id = s.map().layer_by_name("portrait").unwrap().id;
        s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().path = Some(format!("file://{}", own.display()));
        let said = s.run("raster.georeference", &asked("copy", &link)).unwrap_err();
        assert!(said.contains("is the source of layer 'portrait'"), "{said}");
        assert_eq!(std::fs::read(&own).unwrap(), before);
    });
}

/// A plain GeoTIFF is encoded in memory: past what the memory plans for it is refused, with the way out, not left to run the
/// computer out of memory.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_plain_file_too_large_for_memory_is_refused_with_a_way_out() {
    let (s, dir) = fitted();
    clean_after(&dir, || {
        let raster = crate::cmd::imagery::raster(&s, &json!({"layer": "portrait"}), "test fixture").unwrap();
        let said = crate::cmd::raster::plain_bytes(&raster, "out.tif", 1).unwrap_err();
        assert!(said.starts_with("[error.memory-budget-exceeded]"), "{said}");
        assert!(said.contains("out.tif") && said.contains("memory") && said.contains("cog"), "{said}");
        let (bytes, _) = crate::cmd::raster::plain_bytes(&raster, "out.tif", 64 << 20).unwrap();
        assert_eq!(bytes, rustgis_data::raster::geotiff::write(&raster, 0).unwrap());
        // The command holds to it, here and ahead: nothing is written or added, and a cloud-optimised file, written in pieces,
        // still is.
        let mut s = s;
        crate::cmd::raster::PLAIN_ROOM.with(|room| room.set(Some(1)));
        let layers = s.map().layers.len();
        let file = dir.join("plain.tif");
        let mut p = asked("plain", &file);
        p["cog"] = json!(false);
        let here = s.run("raster.georeference", &p).unwrap_err();
        let said = ahead(&mut s, &p).unwrap_err();
        for e in [&here, &said] {
            assert!(e.contains("plain.tif") && e.contains("memory") && e.contains("cog"), "{e}");
        }
        assert!(listing(&dir).is_empty(), "{:?}", listing(&dir));
        untouched(&s, layers);
        let mut cog = asked("cog", &dir.join("cog.tif"));
        cog["cog"] = json!(true);
        assert!(ahead(&mut s, &cog).is_ok());
        crate::cmd::raster::PLAIN_ROOM.with(|room| room.set(None));
    });
}

/// A four-by-four raster warped onto its own cells. Each band has a distinct value.
#[cfg(not(target_arch = "wasm32"))]
fn band_warp(
    path: &std::path::Path,
    color: rustgis_data::raster::ColorHint,
    values: &[f32],
    ty: &str,
    nodata: Option<f64>,
) -> (Session, Value) {
    use rustgis_data::raster::{Crs, GeoTransform, Raster, geotiff};
    let transform = GeoTransform { origin_x: 10.0, origin_y: 24.0, pixel_width: 1.0, pixel_height: -1.0 };
    let bands = values.iter().map(|n| vec![*n; 16]).collect();
    let r = Raster::new("bands", 4, 4, bands, transform, Crs::LonLat, nodata, color, ty).unwrap();
    let bytes = geotiff::write_all(&r).unwrap();
    let mut s = Session::new(Project::default());
    s.map_mut().add_raster("bands", rustgis_map::RasterLayer::from_written(r, "bands.tif", bytes));
    let p = json!({
        "layer": "bands", "name": "result", "path": path.display().to_string(), "transform": "affine",
        "points": [[0,0,10,24],[4,0,14,24],[0,4,10,20],[4,4,14,20]], "cellSize": 1, "resampling": "nearest"
    });
    (s, p)
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_plain_warp_keeps_every_band_in_the_layers_file() {
    use rustgis_data::raster::ColorHint;
    let dir = output_dir();
    clean_after(&dir, || {
        let file = dir.join("saved.tif");
        for (color, values) in [
            (ColorHint::Gray, vec![15., 45.]),
            (ColorHint::Rgb { alpha: false }, vec![15., 45., 75., 105., 135.]),
            (ColorHint::Rgb { alpha: true }, vec![15., 45., 75., 105., 135.]),
        ] {
            for inline in [true, false] {
                let (mut s, mut p) = band_warp(&file, color.clone(), &values, "UInt8", None);
                p["cog"] = json!(false);
                let mark = s.notice_mark();
                if inline { s.run("raster.georeference", &p) } else { ahead(&mut s, &p) }.unwrap();
                assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("Float32")));
                let layer = s.map().layer_by_name("result").unwrap().raster.as_ref().unwrap();
                assert_eq!(layer.path.as_deref(), file.to_str());
                let read = layer.read_source().unwrap();
                assert_eq!(read.band_count(), values.len());
                assert_eq!(read.color, color);
                assert_eq!(bits(&read), bits(layer.preview_ok("test").unwrap()));
            }
        }
    });
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_warp_refuses_a_cog_that_cant_hold_every_band_before_writing() {
    use rustgis_data::raster::ColorHint;
    let dir = output_dir();
    clean_after(&dir, || {
        let file = dir.join("saved.tif");
        std::fs::write(&file, b"earlier").unwrap();
        for (color, values, kept) in [
            (ColorHint::Gray, vec![15., 45.], 1),
            (ColorHint::GrayAlpha, vec![15., 45., 75.], 2),
            (ColorHint::Rgb { alpha: false }, vec![15., 45., 75., 105., 135.], 3),
            (ColorHint::Rgb { alpha: true }, vec![15., 45., 75., 105., 135.], 4),
        ] {
            for inline in [true, false] {
                let (mut s, mut p) = band_warp(&file, color.clone(), &values, "UInt8", None);
                if !inline {
                    p["name"] = Value::Null;
                    p["cog"] = json!(true);
                }
                let error = if inline {
                    s.run("raster.georeference", &p)
                } else {
                    let read = crate::cmd::reads::read_ahead(&mut s, "raster.georeference", &p)
                        .unwrap()
                        .run(&rustgis_analysis::control::Control::new())
                        .unwrap();
                    assert_eq!(listing(&dir), ["saved.tif"], "nothing was staged");
                    crate::cmd::reads::read_land(&mut s, read)
                }
                .unwrap_err();
                assert!(error.starts_with("[error.cog-band-limit]"), "{error}");
                assert!(error.contains(&format!("{kept} of")) && error.contains(&format!("{} bands", values.len())), "{error}");
                assert!(error.contains("cog") && error.contains("false"), "{error}");
                assert_eq!(listing(&dir), ["saved.tif"]);
                assert_eq!(std::fs::read(&file).unwrap(), b"earlier");
                assert_eq!(s.map().layers.len(), 1);
                let source = s.map().layer_by_name("bands").unwrap().raster.as_ref().unwrap().preview_ok("test").unwrap();
                assert_eq!(source.bands.iter().map(|b| b.data[0]).collect::<Vec<_>>(), values);
            }
        }
    });
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_plain_warp_too_large_for_memory_does_not_suggest_a_cog_that_would_drop_bands() {
    use rustgis_data::raster::ColorHint;
    let dir = output_dir();
    clean_after(&dir, || {
        let (mut s, mut p) = band_warp(&dir.join("saved.tif"), ColorHint::Gray, &[15., 45.], "UInt8", None);
        p["cog"] = json!(false);
        crate::cmd::raster::PLAIN_ROOM.with(|room| room.set(Some(1)));
        let result = ahead(&mut s, &p);
        crate::cmd::raster::PLAIN_ROOM.with(|room| room.set(None));
        let error = result.unwrap_err();
        assert!(error.starts_with("[error.memory-budget-exceeded]"), "{error}");
        assert!(error.contains("memory") && error.contains("smaller") && !error.contains("cog"), "{error}");
        assert!(listing(&dir).is_empty());
        assert_eq!(s.map().layers.len(), 1);
    });
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_warp_reports_scaled_alpha_only_for_the_plain_float_file() {
    use rustgis_data::raster::ColorHint;
    let dir = output_dir();
    clean_after(&dir, || {
        let file = dir.join("saved.tif");
        for (color, values, alpha, cog, nodata) in [
            (ColorHint::GrayAlpha, vec![3855., 21845.], 1, false, None),
            (ColorHint::GrayAlpha, vec![3855., 21845.], 1, true, None),
            (ColorHint::GrayAlpha, vec![3855., 21845., 19275.], 1, false, None),
            (ColorHint::Rgb { alpha: true }, vec![3855., 11565., 19275., 21845., 34695.], 3, false, None),
            // An opaque alpha becomes 1. A no-data marker equal to it is written as NaN.
            (ColorHint::Rgb { alpha: true }, vec![3855., 11565., 19275., 65535., 34695.], 3, false, Some(1.)),
            (ColorHint::Rgb { alpha: true }, vec![3855., 11565., 19275., 65535., 34695.], 3, false, Some(2.)),
        ] {
            for inline in [true, false] {
                let (mut s, mut p) = band_warp(&file, color.clone(), &values, "UInt16", nodata);
                p["cog"] = json!(cog);
                let mark = s.notice_mark();
                if inline { s.run("raster.georeference", &p) } else { ahead(&mut s, &p) }.unwrap();
                let layer = s.map().layer_by_name("result").unwrap().raster.as_ref().unwrap();
                let read = layer.read_source().unwrap();
                assert_eq!(read.data_type, if cog { "UInt16" } else { "Float32" });
                assert_eq!(read.color, color);
                let mut expected = values.clone();
                if !cog {
                    expected[alpha] /= 65535.;
                }
                assert_eq!(read.bands.iter().map(|b| b.data[0]).collect::<Vec<_>>(), expected);
                let said = s.notices_since(mark);
                assert_eq!(read.nodata, nodata.filter(|&d| d != 1.0));
                assert_eq!(said.iter().any(|n| n.text.contains("written as NaN")), nodata == Some(1.));
                let notes = said.iter().filter(|n| n.text.contains("Float32") && n.text.contains("alpha")).collect::<Vec<_>>();
                assert_eq!(notes.len(), usize::from(!cog));
                if !cog {
                    assert!(notes[0].text.contains("UInt16") && notes[0].text.contains("65535"));
                    assert_eq!(notes[0].loss().map(|code| code.spec().id), Some("changed.alpha-scale"));
                    assert!(notes[0].translated(|key, _| key.to_string()).unwrap().contains("{band}"));
                }
            }
        }
    });
}

/// A turn leaves NaN corners in a two-band grey image. A no-data value outside 0–255 also needs a float file.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_plain_warp_reports_the_type_the_writer_chose_for_bytes() {
    use rustgis_data::raster::ColorHint;
    let dir = output_dir();
    clean_after(&dir, || {
        let file = dir.join("saved.tif");
        for (color, marker, turn, floats) in [
            (ColorHint::Gray, None, true, true),
            (ColorHint::Gray, None, false, false),
            (ColorHint::GrayAlpha, Some(-1.), false, true),
            (ColorHint::GrayAlpha, Some(255.), false, false),
        ] {
            for inline in [true, false] {
                let (mut s, mut p) = band_warp(&file, color.clone(), &[20., 128.], "UInt8", marker);
                p["cog"] = json!(false);
                if turn {
                    p["points"] = json!([[0, 0, 10, 24], [4, 0, 14, 22], [0, 4, 8, 20], [4, 4, 12, 18]]);
                }
                let mark = s.notice_mark();
                if inline { s.run("raster.georeference", &p) } else { ahead(&mut s, &p) }.unwrap();
                let layer = s.map().layer_by_name("result").unwrap().raster.as_ref().unwrap();
                let read = layer.read_source().unwrap();
                assert_eq!(read.data_type, if floats { "Float32" } else { "UInt8" });
                let values = &read.bands[1].data;
                assert_eq!(values.iter().any(|v| v.is_nan()), turn);
                let scaled = floats && color == ColorHint::GrayAlpha;
                assert!(values.contains(&(if scaled { 128. / 255. } else { 128. })));
                let said = s.notices_since(mark);
                let notes: Vec<_> = said.iter().filter(|n| n.text.contains("UInt8") && n.text.contains("Float32")).collect();
                assert_eq!(notes.len(), usize::from(floats));
                if floats {
                    assert_eq!(notes[0].text.contains("divided by 255"), scaled);
                    assert_eq!(notes[0].loss().map(|code| code.spec().id), scaled.then_some("changed.alpha-scale"));
                }
            }
        }
    });
}

/// A grey byte scan turned by the fit has cells outside its picture: the warp hides them with an alpha band. The plain file
/// holds that band as the cloud-optimised one does, so the layer reopens as it is drawn, with its corners see-through.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_grey_scan_keeps_its_transparency_in_a_plain_file_as_in_a_cloud_optimised_one() {
    use base64::Engine as _;
    use image::ImageEncoder as _;
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 95)
        .write_image(
            image::GrayImage::from_fn(40, 20, |x, y| image::Luma([(x * 6 + y * 3) as u8])).as_raw(),
            40,
            20,
            image::ExtendedColorType::L8,
        )
        .unwrap();
    let dir = std::env::temp_dir().join(format!("rustgis-georef-save-grey-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    clean_after(&dir, || {
        let mut s = Session::new(Project::default());
        s.run(
            "layer.addDataBytes",
            &json!({"fileName": "grey.jpg", "data": base64::engine::general_purpose::STANDARD.encode(&jpeg), "as": "scan"}),
        )
        .unwrap();
        // The picture turned 30 degrees: its corners leave the box the warp covers.
        let (sin, cos) = (30f64.to_radians().sin(), 30f64.to_radians().cos());
        let at = |c: f64, r: f64| json!([c, r, 10.0 + 0.1 * (c * cos - r * sin), 22.0 - 0.1 * (c * sin + r * cos)]);
        let points = json!([at(0.0, 0.0), at(40.0, 0.0), at(0.0, 20.0), at(40.0, 20.0)]);
        s.run("raster.georeference", &json!({"layer": "grey", "transform": "affine", "points": points, "keepSource": true})).unwrap();
        let ask = |name: &str, cog: bool| json!({"layer": "grey", "transform": "affine", "points": points, "name": name, "path": dir.join(format!("{name}.tif")).display().to_string(), "cog": cog});
        let mut read = Vec::new();
        for (name, cog, inline) in
            [("cog_ahead", true, false), ("plain_ahead", false, false), ("cog_inline", true, true), ("plain_inline", false, true)]
        {
            let p = ask(name, cog);
            let answer = if inline { s.run("raster.georeference", &p).unwrap() } else { ahead(&mut s, &p).unwrap() };
            let file = rustgis_data::raster::read_path(&dir.join(format!("{name}.tif"))).unwrap();
            assert_eq!(file.bands.len(), 2, "{name}: grey and its alpha: {answer}");
            assert_eq!(file.color, rustgis_data::raster::ColorHint::GrayAlpha, "{name}");
            assert_eq!(file.bands[1].data[0], 0.0, "{name}: the corner is see-through");
            read.push((name, file));
        }
        for (name, file) in &read {
            assert_eq!(bits(file), bits(&read[0].1), "{name}: the same pixels as the cloud-optimised file");
        }
        // The staged writer holds to `every` whether or not it is given the bytes already encoded.
        let (_, staged) =
            crate::cmd::raster::write_plain_staged(&read[1].1, 0, true, &dir.join("staged.tif").display().to_string(), "", None).unwrap();
        staged.commit().unwrap();
        let staged = rustgis_data::raster::read_path(&dir.join("staged.tif")).unwrap();
        assert_eq!((staged.bands.len(), staged.color), (2, rustgis_data::raster::ColorHint::GrayAlpha), "both bands, not band 0 alone");
        std::fs::remove_file(dir.join("staged.tif")).unwrap();
        // Past the memory the plain file is planned, a grey scan's too is refused with the way out of this command (there is no
        // band to give here), here and ahead, and nothing is written.
        let before = listing(&dir);
        crate::cmd::raster::PLAIN_ROOM.with(|room| room.set(Some(1)));
        let big = ask("too_big", false);
        let here = s.run("raster.georeference", &big).unwrap_err();
        let said = ahead(&mut s, &big).unwrap_err();
        crate::cmd::raster::PLAIN_ROOM.with(|room| room.set(None));
        for e in [&here, &said] {
            assert!(e.contains("too_big.tif") && e.contains("memory") && e.contains("cog") && !e.contains("\"band\""), "{e}");
        }
        assert_eq!(listing(&dir), before, "nothing was written");
    });
}

/// What the session reads is never overwritten by the file written: a scan not yet fitted or turned, written over through a
/// link or a hard link to its file.
#[cfg(all(unix, not(target_arch = "wasm32")))]
#[test]
fn a_path_that_is_a_file_something_reads_is_refused_before_anything_is_written() {
    let dir = std::env::temp_dir().join(format!("rustgis-georef-save-reads-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    clean_after(&dir, || {
        let own = dir.join("scan.png");
        image::RgbImage::from_fn(40, 20, |x, y| image::Rgb([x as u8 * 6, y as u8 * 10, 0])).save(&own).unwrap();
        let (link, hard) = (dir.join("link.tif"), dir.join("hard.tif"));
        std::os::unix::fs::symlink(&own, &link).unwrap();
        std::fs::hard_link(&own, &hard).unwrap();
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path": own.display().to_string(), "name": "portrait"})).unwrap();
        let before = std::fs::read(&own).unwrap();
        let refused = |s: &mut Session, p: &Value, source: &str| {
            let here = s.run("raster.georeference", p).unwrap_err();
            assert!(here.contains(&format!("is the source of layer '{source}'")), "{here}");
            let started = crate::cmd::reads::read_ahead(s, "raster.georeference", p).err();
            assert_eq!(started.as_deref(), Some(here.as_str()));
        };
        // A scan not yet fitted, written over through a link or a hard link; turned, the same.
        for path in [&link, &hard] {
            refused(&mut s, &asked("copy", path), "portrait");
        }
        s.run("raster.moveScan", &json!({"layer": "portrait", "extent": [10.0, 20.0, 14.0, 22.0], "turn": 30})).unwrap();
        refused(&mut s, &asked("copy", &link), "portrait");
        assert_eq!(std::fs::read(&own).unwrap(), before, "the scan's file is as it was");
        assert_eq!(listing(&dir), ["hard.tif", "link.tif", "scan.png"], "nothing staged beside them");
    });
}

/// What the session reads is never overwritten by the file written: another layer's source, and a raster with coordinates
/// replaced by its own warp (a second run to the same `path` included); a file nothing reads is written beside them.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_path_that_is_another_layers_source_or_the_rasters_own_file_is_refused() {
    let dir = std::env::temp_dir().join(format!("rustgis-georef-save-layers-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    clean_after(&dir, || {
        let own = dir.join("scan.png");
        image::RgbImage::from_fn(40, 20, |x, y| image::Rgb([x as u8 * 6, y as u8 * 10, 0])).save(&own).unwrap();
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path": own.display().to_string(), "name": "portrait"})).unwrap();
        let refused = |s: &mut Session, p: &Value, source: &str| {
            let here = s.run("raster.georeference", p).unwrap_err();
            assert!(here.contains(&format!("is the source of layer '{source}'")) && here.contains(".tif"), "{here}");
            let started = crate::cmd::reads::read_ahead(s, "raster.georeference", p).err();
            assert_eq!(started.as_deref(), Some(here.as_str()));
        };
        // Another layer's source: the file a layer made from this scan reads.
        let first = dir.join("first.tif");
        ahead(&mut s, &asked("first", &first)).unwrap();
        let written = std::fs::read(&first).unwrap();
        refused(&mut s, &asked("second", &first), "first");
        // A raster with coordinates, warped with no name, replacing its own file.
        let mut no_name = asked("x", &first);
        no_name["layer"] = json!("first");
        no_name.as_object_mut().unwrap().remove("name");
        refused(&mut s, &no_name, "first");
        assert_eq!(std::fs::read(&first).unwrap(), written, "the other layer's file is as it was");
        assert_eq!(listing(&dir), ["first.tif", "scan.png"], "nothing staged beside them");
        // A file that nothing reads is written, in the folder of the others.
        assert!(ahead(&mut s, &asked("third", &dir.join("third.tif"))).is_ok());
    });
}
