//! A geotagged JPEG added as a scan (#3689) says its GPS position wasn't used to place it.

use super::layout_credits::Dir;
use super::*;
use base64::Engine as _;

fn jpeg_scan(tag: u8) -> Vec<u8> {
    jpeg_scan_size(tag, 40, 20)
}

fn jpeg_scan_size(tag: u8, w: u32, h: u32) -> Vec<u8> {
    use image::ImageEncoder as _;
    let mut bytes = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 95);
    let mut exif = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
    exif.extend([tag, 0, 0, 0, 0, 0, 0, 0]);
    encoder.set_exif_metadata(exif).unwrap();
    encoder.encode_image(&image::RgbImage::from_fn(w, h, |x, y| image::Rgb([x as u8 * 6, y as u8 * 10, 0]))).unwrap();
    bytes
}

/// #5100: saved control points always address file pixels, including for a warp.
/// The reference uses the same JPEG with no rotation or mirror.
#[test]
fn scan_file_points_place_the_stored_pixels() {
    for resampling in [None, Some("nearest"), Some("bilinear"), Some("cubic")] {
        for tag in [6, 2, 3, 4, 5, 7, 8, 1] {
            let bytes = jpeg_scan(tag);
            let stored = image::load_from_memory(&bytes).unwrap().into_rgb8();
            let mut s = Session::new(Project::default());
            let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
            s.run("layer.addDataBytes", &json!({"fileName":"portrait.jpg","data":data,"as":"scan"})).unwrap();
            let mut args = json!({"layer":"portrait","points":[[0,0,10,2],[40,0,14,2],[0,20,10,0],[40,20,14,0]]});
            if let Some(method) = resampling {
                args["transform"] = json!("affine");
                args["cellSize"] = json!(0.1);
                args["resampling"] = json!(method);
            }
            s.run("raster.georeference", &args).unwrap();
            let r = s.map().layers.last().unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
            assert_eq!((r.width, r.height), stored.dimensions(), "EXIF {tag}, {resampling:?}");
            assert!((r.transform.origin_x - 10.).abs() < 1e-9 && (r.transform.origin_y - 2.).abs() < 1e-9);
            for (c, band) in r.bands.iter().take(3).enumerate() {
                assert!(band.data.iter().copied().eq(stored.pixels().map(|p| f32::from(p[c]))), "EXIF {tag}, {resampling:?}");
            }
        }
    }
}

fn portrait(tag: u8) -> Session {
    let mut s = Session::new(Project::default());
    let data = base64::engine::general_purpose::STANDARD.encode(jpeg_scan(tag));
    s.run("layer.addDataBytes", &json!({"fileName":"portrait.jpg","data":data,"as":"scan"})).unwrap();
    s
}

#[test]
fn scan_task_requires_exif_for_jpeg_imports() {
    let data = base64::engine::general_purpose::STANDARD.encode(jpeg_scan(6));
    let mut step = crate::project::TaskStep {
        title: "Import".into(),
        instructions: String::new(),
        command: "layer.addDataBytes".into(),
        params: json!({"fileName":"portrait.JPG","data":data,"as":"scan"}),
    };
    let needs_exif = |step: &crate::project::TaskStep| {
        crate::project::capabilities::task_capabilities(std::slice::from_ref(step)).contains(&"scan-exif")
    };
    assert!(needs_exif(&step));
    step.params["fileName"] = json!("portrait.png");
    assert!(needs_exif(&step));
    step.params["data"] = json!("iVBORw0KGgo=");
    assert!(!needs_exif(&step));
    step.command = "layer.addData".into();
    step.params = json!({"path":"example.jpeg"});
    assert!(needs_exif(&step));
    step.params = json!({"path":"portrait.png"});
    assert!(needs_exif(&step), "a linked .png can contain a JPEG");
    step.params = json!({"path":"example.tif","as":"scan"});
    assert!(!needs_exif(&step));

    // Without a recognised extension, URL imports sniff the bytes. The
    // sniffer cannot select a JPEG scan and calls a KMZ a generic ZIP,
    // whose reader skips ground overlays. Revisit this if either changes.
    let url = "https://x.org/download?name=map.jpg";
    let named = crate::cmd::layer::url_file_name;
    assert!(named(url, &jpeg_scan(6)).is_err());
    assert_eq!(named(url, b"PK\x03\x04").unwrap(), "download.zip");
    for command in ["layer.addUrl", "layer.addDownload"] {
        step.command = command.into();
        step.params = json!({"url":url});
        assert!(!needs_exif(&step));
        step.params["url"] = json!("https://x.org/site.kml");
        assert!(needs_exif(&step), "a KML address can serve a KMZ");
    }
}

#[test]
fn scan_file_points_survive_pixel_edits_and_reopening() {
    let dir = Dir::new("scan-edited");
    let project = dir.0.join("edited.rgis");
    let mut s = portrait(6);
    s.run("raster.georeference", &json!({"layer":"portrait","extent":[10,0,12,4]})).unwrap();
    let args = json!({"layer":"portrait","points":[[0,0,10,2],[40,20,14,0]]});
    let before = crate::cmd::imagery::raster(&s, &args, "test fixture").unwrap();
    s.run("raster.editPixels", &json!({"layer":"portrait","polygon":[[10,4],[10.2,4],[10.2,3.8],[10,3.8]],"value":199})).unwrap();
    let edited = crate::cmd::imagery::raster(&s, &args, "test fixture").unwrap();
    assert_eq!(edited.file_grid(), before.file_grid());
    s.run("project.save", &json!({"path":project})).unwrap();
    let mut again = Session::new(Project::default());
    again.run("project.open", &json!({"path":project})).unwrap();
    let reopened = crate::cmd::imagery::raster(&again, &args, "test fixture").unwrap();
    assert_eq!(reopened.file_grid(), before.file_grid());
    let landed = again.run("raster.georeference", &args).unwrap();
    let placed = out_raster(&again, &landed);
    assert_eq!((placed.width, placed.height), (40, 20));
    assert_eq!(placed.bands[0].data[19 * 40], 199.);
}

#[test]
fn scan_linked_placement_refuses_a_changed_exif_tag() {
    let dir = Dir::new("scan-changed");
    let path = dir.0.join("portrait.jpg");
    let project = dir.0.join("linked.rgis");
    std::fs::write(&path, jpeg_scan(6)).unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path":path,"as":"scan"})).unwrap();
    s.run("project.save", &json!({"path":project})).unwrap();
    // A half turn relative to the saved tag leaves both dimensions unchanged.
    std::fs::write(&path, jpeg_scan(8)).unwrap();
    let mut again = Session::new(Project::default());
    again.run("project.open", &json!({"path":project})).unwrap();
    let layer = again.map().layers[0].raster.as_ref().unwrap();
    assert!(layer.data.is_none());
    assert!(layer.error.as_deref().unwrap().contains("orientation"));
}

#[test]
fn scan_file_points_survive_placing_by_extent_and_reopening() {
    let dir = Dir::new("scan-placed");
    let project = dir.0.join("placed.rgis");
    let layer = |s: &Session| crate::cmd::imagery::raster(s, &json!({"layer":"portrait"}), "test fixture").unwrap();
    for (tag, step) in [(6, 1), (2, 1), (6, 2), (1, 2)] {
        let mut s = portrait(tag);
        if step > 1 {
            let r = layer(&s);
            let reduced = (*r).clone().read_at_step(step, (r.width * step, r.height * step));
            s.map_mut().layers.last_mut().unwrap().raster.as_mut().unwrap().data =
                Some(rustgis_data::raster::LayerPixels::new(std::sync::Arc::new(reduced)));
        }
        let original = layer(&s);
        s.run("raster.georeference", &json!({"layer":"portrait","extent":[10,0,12,4]})).unwrap();
        s.run("project.save", &json!({"path":project})).unwrap();
        let mut again = Session::new(Project::default());
        again.run("project.open", &json!({"path":project})).unwrap();
        let reopened = layer(&again);
        assert_eq!(reopened.file_grid(), original.file_grid());
        assert_eq!(reopened.file_position(0.5, 0.5), original.file_position(0.5, 0.5));
        let args = json!({"layer":"portrait","points":[[0,0,10,2],[40*step,20*step,14,0]]});
        s.run("raster.georeference", &args).unwrap();
        again.run("raster.georeference", &args).unwrap();
        assert_eq!(layer(&again).transform, layer(&s).transform);
        assert_eq!(layer(&again).bands[0].data, layer(&s).bands[0].data);
        // A shift restores file order. Its pixels can still be a reduced sample.
        again.run("project.save", &json!({"path":project})).unwrap();
        let mut shifted = Session::new(Project::default());
        shifted.run("project.open", &json!({"path":project})).unwrap();
        assert_eq!(layer(&shifted).file_position(1., 1.), (f64::from(step), f64::from(step)));
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn scan_extent_made_ahead_reports_the_same_datum_approximation() {
    use crate::cmd::reads::{read_ahead, read_land};
    use rustgis_analysis::control::Control;
    use rustgis_data::loss::LossCode::ApproximatedTransformation;
    let args = json!({"layer":"portrait","extent":[-80.,39.,-79.,40.],"crs":4267});
    for ahead in [false, true] {
        let mut s = portrait(6);
        let mark = s.notice_mark();
        if ahead {
            let job = read_ahead(&mut s, "raster.georeference", &args).unwrap();
            let read = std::thread::Builder::new().spawn(move || job.run(&Control::new())).unwrap().join().unwrap().unwrap();
            read_land(&mut s, read).unwrap();
        } else {
            s.run("raster.georeference", &args).unwrap();
        }
        let notices = s.notices_since(mark).iter().filter(|n| n.loss() == Some(ApproximatedTransformation)).count();
        assert_eq!(notices, 1, "ahead={ahead}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn scan_extent_runs_ahead_and_refuses_a_changed_view_or_source() {
    use crate::cmd::reads::{read_ahead, read_land};
    use rustgis_analysis::control::Control;
    let mut s = portrait(6);
    s.view_size = (800., 600.);
    let view = json!({"layer":"portrait","extent":"view"});
    let bbox = json!({"layer":"portrait","extent":[10,0,12,4]});
    let start = |s: &mut Session, args: &Value| {
        let job = read_ahead(s, "raster.georeference", args).unwrap();
        assert!(job.reads(), "{args}");
        job
    };
    let cancelled = Control::new();
    cancelled.cancel();
    assert!(start(&mut s, &bbox).run(&cancelled).is_err());
    let pending = start(&mut s, &view).run(&Control::new()).unwrap();
    s.view_size = (640., 480.);
    assert!(read_land(&mut s, pending).unwrap_err().contains("view changed"));
    let pending = start(&mut s, &bbox).run(&Control::new()).unwrap();
    let fit = start(&mut s, &view).run(&Control::new()).unwrap();
    read_land(&mut s, fit).unwrap();
    assert!(read_land(&mut s, pending).unwrap_err().contains("layer changed"));
    let read = start(&mut s, &bbox).run(&Control::new()).unwrap();
    let landed = read_land(&mut s, read).unwrap();
    let r = out_raster(&s, &landed);
    assert_eq!((r.width, r.height), (20, 40));
    assert_eq!(landed["extent"], json!([10.0, 0.0, 12.0, 4.0]));
    assert_eq!(r.file_grid().size(), (40, 20));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn scan_file_shift_refuses_crs_before_starting_work() {
    let mut s = portrait(6);
    for key in ["crs", "pointsCrs"] {
        let mut args = json!({"layer":"portrait","points":[[0,0,10,2],[40,20,14,0]]});
        args[key] = json!(3857);
        let error = s.run("raster.georeference", &args).unwrap_err();
        assert_eq!(crate::cmd::reads::read_ahead(&mut s, "raster.georeference", &args).err(), Some(error));
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn scan_file_shift_runs_ahead_and_refuses_replaced_pixels() {
    use crate::cmd::reads::{read_ahead, read_land};
    use rustgis_analysis::control::Control;
    let mut s = portrait(6);
    let args = json!({"layer":"portrait","points":[[0,0,10,2],[40,20,14,0]]});
    let start = |s: &mut Session| read_ahead(s, "raster.georeference", &args).unwrap();
    let job = start(&mut s);
    assert!(job.reads());
    let cancel = Control::new();
    cancel.cancel();
    assert!(job.run(&cancel).is_err());
    let read = start(&mut s).run(&Control::new()).unwrap();
    s.run("raster.georeference", &json!({"layer":"portrait","extent":[10,0,12,4]})).unwrap();
    assert!(read_land(&mut s, read).unwrap_err().contains("layer changed"));
    let read = start(&mut s).run(&Control::new()).unwrap();
    let landed = read_land(&mut s, read).unwrap();
    let r = out_raster(&s, &landed);
    assert_eq!((r.width, r.height), (40, 20));
    assert_eq!(landed["extent"], json!([10.0, 0.0, 14.0, 2.0]));
}

/// A pending placement must not follow a reload even if the path and layer id
/// are unchanged and the first JPEG had no rotation.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn scan_file_shift_refuses_a_reload_at_the_same_path() {
    use crate::cmd::reads::{read_ahead, read_land};
    use rustgis_analysis::control::Control;
    let dir = Dir::new("scan-reload");
    let path = dir.0.join("photo.jpg");
    for tag in [1, 6] {
        std::fs::write(&path, jpeg_scan(tag)).unwrap();
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path":path, "as":"scan"})).unwrap();
        let id = s.map().layers[0].id;
        let args = json!({"layer":id,"points":[[0,0,10,2],[40,20,14,0]]});
        let job = read_ahead(&mut s, "raster.georeference", &args).unwrap();
        std::fs::write(&path, jpeg_scan_size(tag, 20, 10)).unwrap();
        s.run("layer.reloadData", &json!({"layer":id})).unwrap();
        let r = crate::cmd::imagery::raster(&s, &args, "test fixture").unwrap();
        assert_eq!(r.file_grid().size(), (20, 10));
        let read = job.run(&Control::new()).unwrap();
        assert!(read_land(&mut s, read).unwrap_err().contains("layer changed"));
        assert!(std::sync::Arc::ptr_eq(&r, &crate::cmd::imagery::raster(&s, &args, "test fixture").unwrap()));
    }
}

/// A scan placed before #5100 used the stored pixels, including for a phone portrait.
#[test]
fn jpeg_placement_reopens_in_the_order_used_to_lay_out_the_scan() {
    let dir = Dir::new("scan-exif");
    let path = dir.0.join("portrait.jpg");
    let project = dir.0.join("portrait.rgis");
    for tag in [6, 2] {
        let bytes = jpeg_scan(tag);
        std::fs::write(&path, &bytes).unwrap();
        let stored = image::load_from_memory(&bytes).unwrap().into_rgb8();
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path": path})).unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
        s.run("layer.addDataBytes", &json!({"fileName":"embedded.jpg","data":data,"as":"scan"})).unwrap();
        s.run("project.save", &json!({"path":project})).unwrap();
        let mut saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&project).unwrap()).unwrap();
        assert!(saved["requires"].as_array().unwrap().contains(&json!("scan-exif")));
        let mut again = Session::new(Project::default());
        again.run("project.open", &json!({"path":project})).unwrap();
        assert_eq!(again.map().layers.len(), 2);
        for (before, after) in s.map().layers.iter().zip(&again.map().layers) {
            let a = before.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
            let b = after.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
            assert_eq!((b.width, b.height), if tag == 6 { (20, 40) } else { (40, 20) });
            assert_eq!(a.transform, b.transform);
            assert_eq!(a.bands[0].data, b.bands[0].data);
        }

        // A legacy project has the original landscape box and no EXIF marker.
        saved["requires"].as_array_mut().unwrap().retain(|v| v != "scan-exif");
        for layer in saved["maps"][0]["layers"].as_array_mut().unwrap() {
            let raster = layer["raster"].as_object_mut().unwrap();
            raster.remove("scan_exif");
            raster.insert("placement".into(), json!([10., 0., 12., 1.]));
        }
        std::fs::write(&project, serde_json::to_vec(&saved).unwrap()).unwrap();
        let mut old = Session::new(Project::default());
        old.run("project.open", &json!({"path":project})).unwrap();
        assert_eq!(old.map().layers.len(), 2);
        for layer in &old.map().layers {
            let scan = layer.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
            assert_eq!((scan.width, scan.height), stored.dimensions(), "EXIF {tag}");
            assert_eq!((scan.transform.pixel_width, scan.transform.pixel_height), (0.05, -0.05));
            assert!(scan.bands[0].data.iter().copied().eq(stored.pixels().map(|p| f32::from(p[0]))));
        }
    }
}

/// The GPS notices since `mark`.
fn said(s: &Session, mark: u64) -> usize {
    s.notices_since(mark).iter().filter(|n| n.loss().is_some_and(|l| l.spec().id == "dropped.photo-position")).count()
}

#[test]
fn a_geotagged_jpeg_added_as_a_scan_says_so_also_when_the_project_is_reopened() {
    let dir = Dir::new("scan-gps");
    let photo = dir.0.join("geotagged.jpg");
    std::fs::write(&photo, rustgis_data::photo::example(true, (43.467_157, "N"), (11.885_126, "E"))).unwrap();
    let path = photo.display().to_string();
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path, "as": "scan"})).unwrap();
    assert_eq!(said(&s, mark), 1, "{:?}", s.notices_since(mark));

    let project = dir.0.join("scan.rgis").display().to_string();
    s.run("project.save", &json!({"path": project})).unwrap();
    let mut again = Session::new(Project::default());
    let mark = again.notice_mark();
    again.run("project.open", &json!({"path": project})).unwrap();
    assert_eq!(said(&again, mark), 1, "{:?}", again.notices_since(mark));

    // Uploaded bytes say it too.
    let data = base64::engine::general_purpose::STANDARD.encode(std::fs::read(&photo).unwrap());
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addDataBytes", &json!({"fileName": "geotagged.jpg", "data": data, "as": "scan"})).unwrap();
    assert_eq!(said(&s, mark), 1, "{:?}", s.notices_since(mark));

    // Added as a photo, its position is used: nothing to say.
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path})).unwrap();
    assert_eq!(said(&s, mark), 0, "{:?}", s.notices_since(mark));
}

/// #4857: a JPEG with no GPS position opens as a scan, as an untagged PNG does; one with a position stays a photo.
#[test]
fn a_jpeg_without_a_gps_position_opens_as_a_scan_and_one_with_a_position_stays_a_photo() {
    let dir = Dir::new("jpeg-no-gps");
    // 0, 0 is what a camera writes before it has a fix: no position.
    let nofix = rustgis_data::photo::example(true, (0.0, "N"), (0.0, "E"));
    let tagged = rustgis_data::photo::example(true, (43.467_157, "N"), (11.885_126, "E"));
    let (a, b) = (dir.0.join("map.jpg"), dir.0.join("camera.jpg"));
    std::fs::write(&a, &nofix).unwrap();
    std::fs::write(&b, &tagged).unwrap();

    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": a.display().to_string()})).unwrap();
    assert_eq!(said(&s, mark), 0, "a clean scan says nothing: {:?}", s.notices_since(mark));
    let layer = s.map().layers.last().unwrap();
    let raster = layer.raster.as_ref().expect("a scan is a raster layer");
    assert!(raster.preview_ok("test fixture").is_some_and(|d| !d.georeferenced), "marked not georeferenced");
    assert!(s.map().layer_by_name("Photos").is_none());

    s.run("layer.addData", &json!({"path": b.display().to_string()})).unwrap();
    assert!(s.map().layer_by_name("Photos").is_some_and(|l| rustgis_data::photo::is_photo_layer(&l.dataset)));

    // Uploaded bytes decide the same way.
    let up = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addDataBytes", &json!({"fileName": "map.jpg", "data": up(&nofix)})).unwrap();
    assert_eq!(said(&s, mark), 0, "{:?}", s.notices_since(mark));
    assert!(s.map().layer_by_name("map").is_some_and(|l| l.raster.is_some()), "the upload is a raster named after its file");
    assert!(s.map().layer_by_name("Photos").is_none());
    s.run("layer.addDataBytes", &json!({"fileName": "camera.jpg", "data": up(&tagged)})).unwrap();
    assert!(s.map().layer_by_name("Photos").is_some());

    // A file that can't be read fails as it always has, not as a scan.
    let mut s = Session::new(Project::default());
    assert!(s.run("layer.addData", &json!({"path": dir.0.join("missing.jpg").display().to_string()})).is_err());
}

/// #4857: a position far into the file (past a MiB of fill) is still found, so the file stays a photo, as `layer.addPhotos` maps it,
/// by path and by bytes alike.
#[test]
fn a_jpeg_with_its_position_far_into_the_file_stays_a_photo() {
    let dir = Dir::new("jpeg-far-gps");
    let tagged = rustgis_data::photo::example(true, (43.467_157, "N"), (11.885_126, "E"));
    let far = [&tagged[..2], &vec![0xFF; (1 << 20) + 16][..], &tagged[2..]].concat();
    let file = dir.0.join("far.jpg");
    std::fs::write(&file, &far).unwrap();

    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": file.display().to_string()})).unwrap();
    assert!(s.map().layer_by_name("Photos").is_some_and(|l| rustgis_data::photo::is_photo_layer(&l.dataset)), "a photo, not a scan");
    assert_eq!(said(&s, mark), 0, "{:?}", s.notices_since(mark));

    let data = base64::engine::general_purpose::STANDARD.encode(&far);
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addDataBytes", &json!({"fileName": "far.jpg", "data": data})).unwrap();
    assert!(s.map().layer_by_name("Photos").is_some_and(|l| rustgis_data::photo::is_photo_layer(&l.dataset)));
    assert_eq!(said(&s, mark), 0, "{:?}", s.notices_since(mark));
}

/// #4857: a JPEG fetched by address decides as an upload does.
#[test]
fn a_jpeg_fetched_by_address_without_a_position_opens_as_a_scan_and_one_with_a_position_stays_a_photo() {
    let nofix = rustgis_data::photo::example(true, (0.0, "N"), (0.0, "E"));
    let tagged = rustgis_data::photo::example(true, (43.467_157, "N"), (11.885_126, "E"));
    let (base, _) = serve_files(vec![("/map.jpg".into(), nofix), ("/camera.jpg".into(), tagged)]);

    let mut s = Session::new(Project::default());
    s.run("layer.addUrl", &json!({"url": format!("{base}/map.jpg")})).unwrap();
    assert!(s.map().layers.last().is_some_and(|l| l.raster.is_some()), "a scan");
    assert!(s.map().layer_by_name("Photos").is_none());

    s.run("layer.addUrl", &json!({"url": format!("{base}/camera.jpg")})).unwrap();
    assert!(s.map().layer_by_name("Photos").is_some_and(|l| rustgis_data::photo::is_photo_layer(&l.dataset)));
}

/// #4857: only a JPEG with no position is a scan; a file of another kind under a `.jpg` name (a GeoTIFF, say) keeps its old
/// route, which refuses it by name, rather than losing its coordinates as a scan.
#[test]
fn a_file_that_is_not_a_jpeg_under_a_jpg_name_is_not_taken_for_a_scan() {
    let dir = Dir::new("jpeg-misnamed");
    // A real picture, so that a scan would open it: only its content says it is no JPEG.
    let mut tiff = Vec::new();
    image::RgbaImage::from_pixel(8, 4, image::Rgba([30, 200, 30, 255]))
        .write_to(&mut std::io::Cursor::new(&mut tiff), image::ImageFormat::Png)
        .unwrap();
    let file = dir.0.join("grid.jpg");
    std::fs::write(&file, &tiff).unwrap();

    let mut s = Session::new(Project::default());
    let error = s.run("layer.addData", &json!({"path": file.display().to_string()})).unwrap_err();
    assert!(error.contains("1 photo left out") && error.contains("no EXIF"), "{error}");
    assert!(s.map().layers.is_empty(), "no scan from a path");

    let data = base64::engine::general_purpose::STANDARD.encode(&tiff);
    let mut s = Session::new(Project::default());
    let error = s.run("layer.addDataBytes", &json!({"fileName": "grid.jpg", "data": data})).unwrap_err();
    assert!(error.contains("1 photo left out") && error.contains("no EXIF"), "{error}");
    assert!(s.map().layers.is_empty(), "no scan from bytes");
}

/// #4857: a JPEG whose GPS coordinates are out of range opens as a scan and says its position could not be read,
/// by path and as uploaded bytes.
#[test]
fn a_jpeg_with_an_out_of_range_position_opens_as_a_scan_and_says_so() {
    let dir = Dir::new("jpeg-bad-gps");
    let bad = rustgis_data::photo::example(true, (95.0, "N"), (11.885_126, "E"));
    let path = dir.0.join("bad.jpg");
    std::fs::write(&path, &bad).unwrap();
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    assert_eq!(said(&s, mark), 1, "{:?}", s.notices_since(mark));
    assert!(s.map().layers.last().unwrap().raster.is_some() && s.map().layer_by_name("Photos").is_none());

    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    let data = base64::engine::general_purpose::STANDARD.encode(&bad);
    s.run("layer.addDataBytes", &json!({"fileName": "bad.jpg", "data": data})).unwrap();
    assert_eq!(said(&s, mark), 1, "{:?}", s.notices_since(mark));
    assert!(s.map().layer_by_name("bad").is_some_and(|l| l.raster.is_some()) && s.map().layer_by_name("Photos").is_none());
}

/// #4857: a JPEG with no GPS position and a world file beside it keeps the route it had: a world file that can't place it
/// (no `.prj`) leaves the photo out, named, rather than opening a scan that drops it unread; with a `.prj` it is placed.
#[test]
fn a_jpeg_without_a_position_and_with_a_world_file_keeps_its_route() {
    let dir = Dir::new("jpeg-world-file");
    let path = dir.0.join("map.jpg");
    std::fs::write(&path, rustgis_data::photo::example(true, (0.0, "N"), (0.0, "E"))).unwrap();
    std::fs::write(dir.0.join("map.jgw"), "0.001\n0\n0\n-0.001\n11.8\n43.5\n").unwrap();
    let file = path.display().to_string();

    let mut s = Session::new(Project::default());
    let error = s.run("layer.addData", &json!({"path": file})).unwrap_err();
    assert!(error.contains("1 photo left out") && error.contains("no GPS position"), "{error}");
    assert!(s.map().layers.is_empty(), "not a scan that drops the world file");

    std::fs::write(dir.0.join("map.prj"), rustgis_data::raster::wkt::to_wkt(rustgis_data::raster::Crs::LonLat).unwrap()).unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": file})).unwrap();
    let raster = s.map().layers.last().and_then(|l| l.raster.as_ref()).expect("a raster");
    assert!(raster.preview_ok("test fixture").is_some_and(|d| d.georeferenced), "placed by its world file");
}

/// #4857: a JPEG with no position read ahead as a scan lands as one, as the desktop runs a local file, even if the file is
/// gone by then: the decision made with the read stands.
#[test]
fn a_jpeg_read_ahead_as_a_scan_lands_as_one_when_the_file_is_gone() {
    let dir = Dir::new("jpeg-ahead");
    let path = dir.0.join("map.jpg");
    std::fs::write(&path, rustgis_data::photo::example(true, (0.0, "N"), (0.0, "E"))).unwrap();
    let mut s = Session::new(Project::default());
    let p = json!({"path": path.display().to_string()});
    let ahead = crate::cmd::reads::read_ahead(&mut s, "layer.addData", &p).unwrap();
    assert!(ahead.reads(), "a scan is read off the frame");
    let read = ahead.run(&rustgis_analysis::control::Control::new()).unwrap();
    std::fs::remove_file(&path).unwrap();
    crate::cmd::reads::read_land(&mut s, read).unwrap();
    assert!(s.map().layers.last().is_some_and(|l| l.raster.is_some()), "a scan, not a photo that fails on the missing file");
    assert!(s.map().layer_by_name("Photos").is_none());
}

/// #4857: several JPEGs added one after another, as a drop of many files does, each take their own route: a photo with a position
/// joins the photo layer, each one without a position is a raster layer of its own, and no notice counts photos left out.
#[test]
fn several_jpegs_added_together_each_take_their_own_route() {
    let dir = Dir::new("jpeg-several");
    let tagged = rustgis_data::photo::example(true, (43.467_157, "N"), (11.885_126, "E"));
    let nofix = rustgis_data::photo::example(true, (0.0, "N"), (0.0, "E"));
    let files: Vec<(String, &Vec<u8>)> = [("a.jpg", &nofix), ("b.jpg", &tagged), ("c.jpg", &nofix), ("d.jpg", &nofix)]
        .into_iter()
        .map(|(name, bytes)| {
            let path = dir.0.join(name);
            std::fs::write(&path, bytes).unwrap();
            (path.display().to_string(), bytes)
        })
        .collect();
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    for (path, _) in &files {
        s.run("layer.addData", &json!({"path": path})).unwrap();
    }
    let rasters = s.map().layers.iter().filter(|l| l.raster.is_some()).count();
    assert_eq!(rasters, 3, "one raster layer for each JPEG with no position");
    assert!(
        s.map().layer_by_name("Photos").is_some_and(|l| rustgis_data::photo::is_photo_layer(&l.dataset)),
        "the photo joins the photo layer"
    );
    let counted = s.notices_since(mark).iter().filter(|n| n.text.contains("left out")).count();
    assert_eq!(counted, 0, "{:?}", s.notices_since(mark));
}

/// #5498: a refit of an EXIF quarter-turned scan keeps `sourceSize` in display order (20 × 40)
/// while `warp::warp` footprints file order (40 × 20). The pre-admission check must use file order
/// so a sheared refit is refused before reading the file instead of underestimating the output.
#[test]
fn exif_quarter_turned_scan_refit_uses_file_order_for_memory_budget() {
    let dir = Dir::new("scan-exif-refit-budget");
    let path = dir.0.join("portrait.jpg");
    std::fs::write(&path, jpeg_scan(6)).unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "as": "scan"})).unwrap();

    // First fit on the EXIF tag-6 JPEG (stored 40 × 20, displayed 20 × 40).
    let fit_points =
        json!([[0, 0, 500_000, 4_000_000], [40, 0, 500_400, 4_000_000], [0, 20, 500_000, 3_999_800], [40, 20, 500_400, 3_999_800]]);
    s.run(
        "raster.georeference",
        &json!({
            "layer": "portrait",
            "transform": "affine",
            "pointsCrs": 32613,
            "points": fit_points,
            "resampling": "nearest",
            "cellSize": 10.0,
            "keepSource": true,
        }),
    )
    .unwrap();

    // Remove the file so any path that underestimates and proceeds fails with a file error.
    std::fs::remove_file(&path).unwrap();

    // Sheared affine (u, v) -> (500000 + u, 4000000 - (10*u + v)):
    // file-order 40 × 20 covers 40 × 420 (area 16_800), while wrong display-order 20 × 40 covers
    // 20 × 240 (area 4_800) — a 3.5× difference. Pick cellSize so file-order output is ~2× the
    // planned budget (refused) while display-order output is ~0.57× (would try to read the file).
    let budget = rustgis_data::memory::planned(256 << 20, usize::MAX, 1) as f64;
    let cell = (12.0 * (40.0 * 420.0) / (2.0 * budget)).sqrt();
    let shear_points: Vec<Value> = [(0.0, 0.0), (40.0, 0.0), (0.0, 20.0), (40.0, 20.0), (20.0, 10.0)]
        .iter()
        .map(|&(u, v)| json!([u, v, 500_000.0 + u, 4_000_000.0 - (10.0 * u + v)]))
        .collect();
    let err = s
        .run(
            "raster.georeference",
            &json!({
                "layer": "portrait",
                "transform": "affine",
                "pointsCrs": 32613,
                "points": shear_points,
                "resampling": "nearest",
                "cellSize": cell,
                "keepSource": true,
            }),
        )
        .unwrap_err();
    assert!(err.contains("too large to fit again"), "{err}");
}
