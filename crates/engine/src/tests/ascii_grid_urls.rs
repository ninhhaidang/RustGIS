//! Bare ASCII grids use the caller's CRS on disk, in uploads and at extensionless URLs (#2285).
use super::*;
use rustgis_data::raster::Crs;

const GRID: &str = "ncols 2\nnrows 2\nxllcorner 500000\nyllcorner 4500000\ncellsize 10\nNODATA_value -9999\n1 2\n3 -9999\n";

fn check(s: &Session) {
    let r = s.map().layers.last().unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
    assert_eq!((r.width, r.height, r.crs), (2, 2, Crs::parse("EPSG:32630").unwrap()));
    assert_eq!(
        (r.transform.origin_x, r.transform.origin_y, r.transform.pixel_width, r.transform.pixel_height),
        (500000.0, 4500020.0, 10.0, -10.0)
    );
    assert_eq!(r.bands[0].data, [1.0, 2.0, 3.0, -9999.0]);
    assert_eq!(r.nodata, Some(-9999.0));
    assert!(!r.crs_assumed);
}

fn reopen(s: &Session) {
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(saved["requires"].as_array().unwrap().contains(&json!("ascii-grid-crs")));
    let mut restored: Project = serde_json::from_value(saved).unwrap();
    restored.maps[0].layers.last_mut().unwrap().raster.as_mut().unwrap().reload().unwrap();
    check(&Session::new(restored));
}

/// A grid written to a file of its own, removed however the test ends.
struct GridFile(std::path::PathBuf);

impl GridFile {
    fn new(tag: &str, text: &str) -> Self {
        let path = std::env::temp_dir().join(format!("rustgis-2285-{tag}-{}-{:?}.asc", std::process::id(), std::thread::current().id()));
        std::fs::write(&path, text).unwrap();
        GridFile(path)
    }
}

impl Drop for GridFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn ascii_grid_local_file_uses_supplied_crs_and_reopens() {
    let file = GridFile::new("local", GRID);
    let path = &file.0;
    let mut s = Session::new(Project::default());
    let result = s.run("layer.addData", &json!({"path": path, "crs": "EPSG:32630"}));
    assert!(result.is_ok(), "{result:?}");
    check(&s);
    reopen(&s);
}

#[test]
fn ascii_grid_local_file_is_read_ahead_in_the_supplied_crs() {
    let file = GridFile::new("ahead", GRID);
    let mut s = Session::new(Project::default());
    let p = json!({"path": file.0, "crs": "EPSG:32630"});
    let ahead = crate::cmd::reads::read_ahead(&mut s, "layer.addData", &p).unwrap();
    assert!(ahead.reads());
    let read = ahead.run(&rustgis_analysis::control::Control::new()).unwrap();
    // The read is done: the file is no longer needed to land it.
    drop(file);
    crate::cmd::reads::read_land(&mut s, read).unwrap();
    check(&s);
}

#[test]
fn ascii_grid_uploaded_bytes_use_supplied_crs_and_reopen() {
    use base64::Engine;
    let mut s = Session::new(Project::default());
    let result = s.run(
        "layer.addDataBytes",
        &json!({"fileName": "grid.asc", "data": base64::engine::general_purpose::STANDARD.encode(GRID), "crs": "EPSG:32630"}),
    );
    assert!(result.is_ok(), "{result:?}");
    check(&s);
    assert_eq!(s.undo_depth(), 1);
    s.run("edit.undo", &json!({})).unwrap();
    assert!(s.map().layers.is_empty());
    s.run("edit.redo", &json!({})).unwrap();
    check(&s);
    reopen(&s);
}

#[test]
fn ascii_grid_text_uses_supplied_crs_and_reopens() {
    let mut s = Session::new(Project::default());
    let result = s.run("layer.addDataText", &json!({"fileName": "grid.asc", "text": GRID, "crs": "EPSG:32630"}));
    assert!(result.is_ok(), "{result:?}");
    check(&s);
    reopen(&s);
}

/// A local datum given as the CRS: one loss with its code; WGS 84: none.
const DATUM_CASES: [(&str, usize); 2] = [
    (
        r#"GEOGCS["GCS_Local",DATUM["D_Local_Survey",SPHEROID["Clarke_1866",6378206.4,294.9786982]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#,
        1,
    ),
    (
        r#"GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#,
        0,
    ),
];

/// The datum losses `s` said, `count` of them, and the grid placed in the CRS given.
fn datum_said(s: &Session, count: usize) {
    let losses = s.notices.iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedDatum)).collect::<Vec<_>>();
    assert_eq!(losses.len(), count, "{:?}", s.notices);
    assert!(losses.iter().all(|n| n.text.contains("has no conversion to WGS 84")));
    assert!(!s.map().layers[0].raster.as_ref().unwrap().preview_ok("test fixture").unwrap().crs_assumed);
}

#[test]
fn ascii_grid_explicit_wkt_reports_datum_loss_but_clean_wkt_does_not() {
    use base64::Engine;
    let grid = GRID.replace("500000", "0").replace("4500000", "0");
    for (wkt, count) in DATUM_CASES {
        let mut s = Session::new(Project::default());
        s.run(
            "layer.addDataBytes",
            &json!({"fileName":"grid.asc", "data":base64::engine::general_purpose::STANDARD.encode(&grid), "crs":wkt}),
        )
        .unwrap();
        datum_said(&s, count);
    }
}

/// The same through a grid file on disk, which has a reader path of its own (#3834 review).
#[test]
fn ascii_grid_file_with_explicit_wkt_reports_datum_loss_but_clean_wkt_does_not() {
    let grid = GRID.replace("500000", "0").replace("4500000", "0");
    for (i, (wkt, count)) in DATUM_CASES.into_iter().enumerate() {
        let file = GridFile::new(&format!("datum-{i}"), &grid);
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path": file.0, "crs": wkt})).unwrap();
        datum_said(&s, count);
    }
}

/// The same read ahead and landed, as the desktop runs a local file.
#[test]
fn ascii_grid_file_read_ahead_with_explicit_wkt_reports_datum_loss_but_clean_wkt_does_not() {
    let grid = GRID.replace("500000", "0").replace("4500000", "0");
    for (i, (wkt, count)) in DATUM_CASES.into_iter().enumerate() {
        let file = GridFile::new(&format!("ahead-datum-{i}"), &grid);
        let mut s = Session::new(Project::default());
        let p = json!({"path": file.0, "crs": wkt});
        let ahead = crate::cmd::reads::read_ahead(&mut s, "layer.addData", &p).unwrap();
        assert!(ahead.reads());
        let read = ahead.run(&rustgis_analysis::control::Control::new()).unwrap();
        crate::cmd::reads::read_land(&mut s, read).unwrap();
        datum_said(&s, count);
    }
}

#[test]
fn ascii_grid_uploaded_bytes_are_read_ahead_with_their_crs() {
    use base64::Engine;
    let mut s = Session::new(Project::default());
    let p = json!({"fileName": "grid.asc", "data": base64::engine::general_purpose::STANDARD.encode(GRID), "crs": "EPSG:32630"});
    let ahead = crate::cmd::reads::read_ahead(&mut s, "layer.addDataBytes", &p).unwrap();
    assert!(ahead.reads(), "ASCII uploads must decode off the desktop frame");
    let read = ahead.run(&rustgis_analysis::control::Control::new()).unwrap();
    crate::cmd::reads::read_land(&mut s, read).unwrap();
    check(&s);
}

#[test]
fn ascii_grid_download_is_prepared_off_the_desktop_frame() {
    let p = json!({"crs": "EPSG:32630"});
    let (name, page, place, layers) = crate::cmd::raster::download_page("https://example.org/grid", &p, GRID.as_bytes()).unwrap();
    assert_eq!(name, "grid.asc");
    let read = crate::cmd::raster::read_download_shared_page(
        &name,
        std::sync::Arc::new(GRID.as_bytes().to_vec()),
        page.as_deref(),
        place,
        layers,
        Some("EPSG:32630"),
        &Default::default(),
    )
    .unwrap();
    let crate::cmd::raster::DownloadRead::Page(r) = read else { panic!("not a raster") };
    assert_eq!(r.crs, Crs::parse("EPSG:32630").unwrap());
}

#[test]
fn ascii_grid_rejects_nontext_crs_even_when_the_coordinates_fit_degrees() {
    use base64::Engine;
    let grid = GRID.replace("500000", "0").replace("4500000", "0");
    for crs in [json!(123), json!(false), json!({})] {
        let mut s = Session::new(Project::default());
        let p = json!({"fileName": "grid.asc", "data": base64::engine::general_purpose::STANDARD.encode(&grid), "crs": crs});
        assert!(s.run("layer.addDataBytes", &p).unwrap_err().contains("crs must be"));
        assert!(s.map().layers.is_empty());
        assert_eq!(s.undo_depth(), 0);
    }
}

#[test]
fn ascii_grid_rejects_bad_crs_or_missing_projected_crs_without_an_edit() {
    use base64::Engine;
    // These coordinates fit degrees: an invalid explicit CRS must not silently become WGS 84.
    let geographic = GRID.replace("500000", "0").replace("4500000", "0");
    for (grid, crs) in [(GRID, None), (geographic.as_str(), Some("not-a-coordinate-system"))] {
        let mut s = Session::new(Project::default());
        let before = serde_json::to_value(&s.project).unwrap();
        let depth = s.undo_depth();
        let mut p = json!({"fileName": "grid.asc", "data": base64::engine::general_purpose::STANDARD.encode(grid)});
        if let Some(crs) = crs {
            p["crs"] = json!(crs);
        }
        let result = s.run("layer.addDataBytes", &p);
        assert!(result.is_err(), "{crs:?}: {result:?}");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
        assert_eq!(s.undo_depth(), depth);
    }
}

#[test]
fn ascii_grid_url_with_or_without_extension_uses_supplied_crs_and_reopens() {
    let base = serve_routes(vec![("/grid", GRID.into())], 8);
    for suffix in ["grid", "grid.asc"] {
        let mut s = Session::new(Project::default());
        let result = s.run("layer.addUrl", &json!({"url": format!("{base}/{suffix}"), "crs": "EPSG:32630"}));
        assert!(result.is_ok(), "{suffix}: {result:?}");
        check(&s);
        reopen(&s);
    }
}

#[test]
fn ascii_grid_explicit_crs_says_when_it_sets_aside_a_differing_prj() {
    const WGS84: &str = r#"GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#;
    let grid = GRID.replace("500000", "0").replace("4500000", "0");
    for (crs, said) in [("EPSG:32630", true), ("EPSG:4326", false)] {
        let dir = std::env::temp_dir().join(format!("rustgis-2285-prj-{}-{}", std::process::id(), said));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("grid.asc");
        std::fs::write(&path, &grid).unwrap();
        std::fs::write(dir.join("grid.prj"), WGS84).unwrap();
        let mut s = Session::new(Project::default());
        let result = s.run("layer.addData", &json!({"path": path, "crs": crs}));
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(result.is_ok(), "{crs}: {result:?}");
        let r = s.map().layers[0].raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
        assert_eq!(r.crs, Crs::parse(crs).unwrap());
        let set_aside = s.notices.iter().filter(|n| n.text.contains("is set aside for the one given")).count();
        assert_eq!(set_aside, usize::from(said), "{crs}: {:?}", s.notices);
    }
}

#[test]
fn ascii_grid_explicit_crs_says_an_unreadable_prj_is_not_read() {
    let dir = std::env::temp_dir().join(format!("rustgis-2285-badprj-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("grid.asc");
    std::fs::write(&path, GRID).unwrap();
    std::fs::write(dir.join("grid.prj"), "not a definition").unwrap();
    let mut s = Session::new(Project::default());
    let result = s.run("layer.addData", &json!({"path": path, "crs": "EPSG:32630"}));
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(result.is_ok(), "{result:?}");
    check(&s);
    assert!(s.notices.iter().any(|n| n.text.contains("the .prj file isn't read")), "{:?}", s.notices);
}

#[test]
fn ascii_grid_proj_definition_without_a_datum_shift_is_said() {
    use base64::Engine;
    for (crs, count) in [("+proj=utm +zone=30 +ellps=clrk66 +units=m +no_defs", 1), ("EPSG:32630", 0)] {
        let mut s = Session::new(Project::default());
        s.run(
            "layer.addDataBytes",
            &json!({"fileName": "grid.asc", "data": base64::engine::general_purpose::STANDARD.encode(GRID), "crs": crs}),
        )
        .unwrap();
        let losses = s.notices.iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedDatum)).count();
        assert_eq!(losses, count, "{crs}: {:?}", s.notices);
    }
}

#[test]
fn ascii_grid_upload_with_fields_is_refused_where_the_command_runs() {
    use base64::Engine;
    let mut s = Session::new(Project::default());
    let p = json!({"fileName": "grid.asc", "data": base64::engine::general_purpose::STANDARD.encode(GRID), "crs": "EPSG:32630", "fields": ["a"]});
    let ahead = crate::cmd::reads::read_ahead(&mut s, "layer.addDataBytes", &p).unwrap();
    assert!(!ahead.reads(), "an ASCII grid isn't opened as a table off the frame");
    // The command line's answer: "fields" is refused for a grid, not an unsupported ".asc".
    let error = s.run("layer.addDataBytes", &p).unwrap_err();
    assert!(error.contains("\"fields\" reads chosen columns"), "{error}");
    assert!(s.map().layers.is_empty());
}

#[test]
fn ascii_grid_text_is_read_ahead_with_its_crs() {
    let mut s = Session::new(Project::default());
    let p = json!({"fileName": "grid.asc", "text": GRID, "crs": "EPSG:32630"});
    assert!(crate::cmd::raster::reads_text_ahead(&p));
    let ahead = crate::cmd::reads::read_ahead(&mut s, "layer.addDataText", &p).unwrap();
    assert!(ahead.reads(), "an ASCII grid's text must be read off the desktop frame");
    let read = ahead.run(&rustgis_analysis::control::Control::new()).unwrap();
    crate::cmd::reads::read_land(&mut s, read).unwrap();
    check(&s);
    reopen(&s);
    assert!(!crate::cmd::raster::reads_text_ahead(&json!({"fileName": "sites.csv", "text": "a\n1\n"})));
}

#[test]
fn ascii_grid_text_past_the_upload_limit_is_refused_before_it_is_read() {
    // The shared limit (the browser's and the desktop's differ), without holding that much text.
    let limit = crate::cmd::raster::MAX_UPLOAD_BYTES;
    assert!(crate::cmd::raster::ascii_text_fits("grid.asc", limit).is_ok());
    let error = crate::cmd::raster::ascii_text_fits("grid.asc", limit + 1).unwrap_err();
    assert_eq!(error, rustgis_data::io::file_too_large("grid.asc", limit as u64 + 1, limit as u64));
}
