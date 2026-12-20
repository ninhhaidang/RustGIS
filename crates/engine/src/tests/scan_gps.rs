//! A geotagged JPEG added as a scan (#3689) says its GPS position wasn't used to place it.

use super::layout_credits::Dir;
use super::*;
use base64::Engine as _;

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
    assert!(raster.data.as_ref().is_some_and(|d| !d.georeferenced), "marked not georeferenced");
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
    assert!(raster.data.as_ref().is_some_and(|d| d.georeferenced), "placed by its world file");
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
