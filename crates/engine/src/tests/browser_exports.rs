//! Exports, saves, packages and shares by command where files are downloaded: the browser has no
//! filesystem to write a path in, so a script's, the Assistant's or a plugin's file is offered as
//! a download instead, or the command says what to do.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use base64::Engine;
use rustgis_data::source::{Batch, FeatureSource, Request, SourceInfo};
use rustgis_data::{Dataset, Feature, Field, FieldType, Geometry, GeometryType, Value as Cell};
use serde_json::{Value, json};

use super::write_notices::Files;
use crate::{CmdResult, OffTheWindow, Project, Session};

/// Exports whose browser download or desktop-only refusal is tested in the file-command and
/// sharing suites below (`a_browser_project_save_downloads_the_project`,
/// `a_browser_file_command_over_the_limit_is_stopped_as_it_is_made`, and the sharing tests),
/// rather than in the layer/map export table above.
const TESTED_AS_FILE_COMMANDS: &[&str] = &[
    "project.save",
    "project.saveAs",
    "share.webMap",
    "share.webLayer",
    "share.locator",
    "share.geodataService",
    "share.webScene",
    "share.linkChart",
    "share.saveWebMap",
    "share.replaceWebLayer",
    "share.saveWebScene",
    "share.saveWebLinkChart",
    "share.upload",
    "share.export3d",
    "presentation.export",
    "time.export",
    "imagery.hostedImagery",
    "imagery.mesh",
    "map.save",
    "layer.save",
    "project.package",
    "map.package",
    "gp.package",
    "map.extractTiles", // Asynchronous ranges: pmtiles_extract_download_matches_the_file below.
];

#[test]
fn pmtiles_extract_reports_source_only_metadata_but_regenerates_extent_and_zooms() {
    use crate::render::rustgis_tiles::pmtiles::{self, NewArchive, TileType};
    let files = Files::new();
    let path = files.path().join("region.pmtiles");
    let archive = NewArchive {
        tile_type: TileType::Mvt,
        gzipped_tiles: false,
        bounds: [-180., -85., 180., 85.],
        metadata: json!({"tiles":["https://example.invalid/{z}/{x}/{y}"],"tilestats":{"layerCount":1},"bounds":[-180,-85,180,85],"minzoom":0,"maxzoom":8,"center":[0,0,0],"attribution":"Survey"}),
    };
    let bytes = pmtiles::write(vec![(1, 1, 0, vec![42])], &archive).unwrap();
    let mut s = super::extract_session(Session::new(Project::default()), &super::serve_ranges(bytes).0);
    let mark = s.notice_mark();
    s.run("map.extractTiles", &json!({"name":"Atlas","bounds":[0,0,12,45],"minZoom":1,"maxZoom":1,"path":path})).unwrap();
    let info = pmtiles::read_info_local(path.to_str().unwrap()).unwrap();
    assert_eq!(info.metadata, json!({"attribution":"Survey"}));
    assert_eq!((info.bounds, info.min_zoom, info.max_zoom), ([0., 0., 12., 45.], 1, 1));
    let notices = s.notices_since(mark);
    let losses: Vec<_> = notices.iter().filter(|n| n.loss().is_some()).collect();
    assert_eq!(losses.len(), 1);
    assert_eq!(losses[0].loss(), Some(rustgis_data::loss::LossCode::DroppedPmtilesMetadata));
    assert!(
        losses[0].text.contains("region.pmtiles")
            && losses[0].text.contains("2 metadata fields")
            && losses[0].text.contains("tiles, tilestats")
    );
}

#[test]
fn pmtiles_extract_download_matches_the_file() {
    use crate::cmd::gp::extract;
    use crate::render::rustgis_tiles::pmtiles;
    let files = Files::new();
    let (url, sent) = super::serve_ranges(super::extract_fixture());
    let mut desktop = super::extract_session(Session::new(Project::default()), &url);
    let params = json!({"name":"Atlas","bounds":[0,0,12,45],"minZoom":1,"maxZoom":1,"path":"east.pmtiles"});
    let path = files.path().join("east.pmtiles");
    let file = path.to_str().unwrap();
    desktop.run("project.saveAs", &json!({"path":files.path().join("atlas.rgis")})).unwrap();
    let mut args = params.clone();
    args["minZoom"] = json!(1.0);
    args["maxZoom"] = json!(1.0);
    let undo = desktop.undo_depth();
    let mark = desktop.notice_mark();
    let answer = desktop.run("map.extractTiles", &args).unwrap();
    assert_eq!(std::path::Path::new(answer["path"].as_str().unwrap()), path);
    assert!(desktop.notices_since(mark).iter().all(|n| n.loss().is_none()));
    assert_eq!(answer["skippedZooms"], json!([]));
    assert_eq!(desktop.undo_depth(), undo);
    assert_eq!(answer["tiles"], 1);
    assert!(sent.load(Ordering::Relaxed) < 32 << 10, "must not download the western tile");
    let info = pmtiles::read_info_local(file).unwrap();
    assert_eq!(info.tile_type, pmtiles::TileType::Png);
    assert_eq!(info.bounds, [0.0, 0.0, 12.0, 45.0]);
    assert_eq!(info.attribution(), "Survey");
    let mut web = super::extract_session(Session::new(Project::default()), &url);
    web.queue_gp_files = true;
    let pending = web.run("map.extractTiles", &params).unwrap();
    assert!(web.take_gp_files().is_empty());
    assert!(web.run("map.extractTiles", &params).is_err());
    assert!(web.acknowledge_gp_file(pending["download"].as_u64().unwrap(), None).is_err());
    while extract::progress(&web).is_some() {
        extract::advance(&mut web, false).unwrap();
    }
    let (name, bytes, delivered) = deliver(&mut web, &pending, None);
    assert_eq!(name, "east.pmtiles");
    assert_eq!(bytes, std::fs::read(file).unwrap());
    assert_eq!(delivered.unwrap()["tiles"], 1);

    let mark = web.notice_mark();
    let mut wider = params.clone();
    wider["minZoom"] = json!(0);
    wider["maxZoom"] = json!(3);
    let pending = web.run("map.extractTiles", &wider).unwrap();
    while extract::progress(&web).is_some() {
        extract::advance(&mut web, false).unwrap();
    }
    let (_, bytes, delivered) = deliver(&mut web, &pending, None);
    assert_eq!(bytes, std::fs::read(file).unwrap());
    assert_eq!(delivered.unwrap()["skippedZooms"], json!([0, 2, 3]));
    let notices = web.notices_since(mark);
    let losses: Vec<_> = notices.iter().filter(|n| n.loss().is_some()).collect();
    assert_eq!(losses.len(), 1);
    assert_eq!(losses[0].loss(), Some(rustgis_data::loss::LossCode::DroppedPmtilesZooms));
    assert!(losses[0].text.contains("east.pmtiles") && losses[0].text.contains("[0, 2, 3]"));
    web.run("map.extractTiles", &params).unwrap();
    assert!(extract::advance(&mut web, true).unwrap_err().contains("cancelled"));
    assert!(web.take_gp_files().is_empty());
    assert_eq!(web.waiting_download_count(), 0);
    web.download_cap = Some(8);
    web.run("map.extractTiles", &params).unwrap();
    let error = loop {
        if let Err(e) = extract::advance(&mut web, false) {
            break e;
        }
        assert!(extract::progress(&web).is_some());
    };
    assert!(error.contains("smaller"), "{error}");
    assert!(web.take_gp_files().is_empty());
}

#[test]
fn pmtiles_extract_refuses_file_urls_before_requesting_the_archive() {
    let (url, requests) = super::serve_ranged_files(vec![("/world.pmtiles".into(), super::extract_fixture())]);
    let mut s = super::extract_session(Session::new(Project::default()), &url);
    for path in ["file:///maps/a.pmtiles", "FiLe:/maps/a.pmtiles"] {
        let args = json!({"index":0,"bounds":[0,0,12,45],"minZoom":1,"maxZoom":1,"path":path});
        let error = s.run("map.extractTiles", &args).unwrap_err();
        assert!(requests.lock().unwrap().is_empty(), "{path} reached the server");
        assert!(error.contains("plain filesystem path") && error.contains("file:"), "{error}");
    }
}

/// Every command that writes a file refuses a `file:` URL for it, in the same words and before it
/// does anything (#6330).
#[test]
fn commands_that_write_a_file_refuse_a_file_url() {
    use crate::policy::{AgentAccess, Call, Effect, Effects, Outcome, Revocation, Scope};
    struct Live;
    impl Revocation for Live {
        fn allows(&self, _: Effects) -> bool {
            true
        }
    }
    let files = Files::new();
    let good = files.path().join("saved.rgis");
    let mut s = Session::new(crate::sample::world_project());
    let layer = s.map().layers[0].name.clone();
    let said = "give a plain filesystem path for the output, not a file: URL";
    let urls = ["file:///maps/a.gpkg", "FiLe:/maps/a.gpkg", " file://maps/a.gpkg"];
    let extra_path_commands =
        ["project.save", "project.saveAs", "project.sessionScript", "gp.historyCode", "gp.historyScript", "stac.exportScript"];
    for command in [
        "share.exportLayer",
        "share.exportMap",
        "share.export3d",
        "layout.export",
        "project.save",
        "project.saveAs",
        "project.package",
        "project.saveTemplate",
        "project.sessionScript",
        "gp.historyCode",
        "gp.historyScript",
        "stac.exportScript",
        "layer.save",
        "map.save",
        "map.package",
        "map.extractTiles",
        "data.convert",
        "raster.mosaic",
    ] {
        for url in urls {
            let error = s.run(command, &json!({"layer": layer, "path": url})).unwrap_err();
            assert_eq!(error, said, "{command} {url}");
        }
    }
    for (command, key) in [("layout.publication", "coverage"), ("stac.download", "folder")] {
        for url in urls {
            let error = s.run(command, &json!({key: url})).unwrap_err();
            assert_eq!(error, said, "{command} {url}");
        }
    }
    // Every writer in the shared destination list, plus the separate path writers and `snapshot`,
    // is refused at admission before command execution.
    let scope = Scope::agent(AgentAccess::CliYes, false, "cli", None, std::sync::Arc::new(Live));
    for command in crate::cmd::exports::AT_PATH.iter().copied().chain(extra_path_commands) {
        for url in urls {
            let call = Call::command(command, json!({"path": url}));
            match s.review(&scope, &call) {
                Outcome::Refused(error) => assert_eq!(error, said, "{command} {url}"),
                Outcome::Allowed | Outcome::NeedsApproval(_) => panic!("{command} {url} was not refused"),
            }
        }
    }
    for url in urls {
        let call = Call::adapter("snapshot", Effects::NONE.with(Effect::Files), json!({"save_path": url}));
        match s.review(&scope, &call) {
            Outcome::Refused(error) => assert_eq!(error, said, "snapshot {url}"),
            Outcome::Allowed | Outcome::NeedsApproval(_) => panic!("snapshot {url} was not refused"),
        }
    }
    assert!(matches!(
        s.review(&scope, &Call::adapter("snapshot", Effects::NONE.with(Effect::Files), json!({"save_path": files.path().join("map.png")}))),
        Outcome::Allowed
    ));
    assert!(matches!(s.review(&scope, &Call::adapter("snapshot", Effects::NONE, json!({}))), Outcome::Allowed));
    let tool =
        json!({"tool": "vectorToPmtiles", "params": {"input": layer, "minZoom": 0, "maxZoom": 0, "output": "file:///maps/a.pmtiles"}});
    assert_eq!(s.run("gp.run", &tool).unwrap_err(), said);
    // Reading from one is as before, and a plain path is written.
    let read = s.run("layer.addData", &json!({"path": "file:///no/such.geojson"})).unwrap_err();
    assert_ne!(read, said);
    s.run("project.saveAs", &json!({"path": good})).unwrap();
    assert!(good.is_file());
    s.run("project.save", &json!({})).unwrap();
}

/// A place that can't be written is refused before the archive is asked for a tile (#6330).
#[test]
fn pmtiles_extract_looks_at_the_output_folder_first() {
    let files = Files::new();
    let (url, requests) = super::serve_ranged_files(vec![("/world.pmtiles".into(), super::extract_fixture())]);
    let mut s = super::extract_session(Session::new(Project::default()), &url);
    let mut run = |path: &str| {
        let args = json!({"index":0,"bounds":[0,0,12,45],"minZoom":1,"maxZoom":1,"path":path});
        let error = s.run("map.extractTiles", &args).unwrap_err();
        assert!(requests.lock().unwrap().is_empty(), "{path} reached the server");
        error
    };
    let missing = files.path().join("no such folder").join("t.pmtiles");
    let error = run(missing.to_str().unwrap());
    assert!(error.contains("folder"), "{error}");
    let regular_file = files.path().join("notes.txt");
    std::fs::write(&regular_file, "text").unwrap();
    let under_file = regular_file.join("t.pmtiles");
    let error = run(under_file.to_str().unwrap());
    assert!(error.contains("folder"), "{error}");
    let elsewhere = if cfg!(windows) { ["/maps/t.pmtiles", "\\maps\\t.pmtiles"] } else { ["C:\\maps\\t.pmtiles", "C:/maps/t.pmtiles"] };
    for path in elsewhere {
        let error = run(path);
        assert!(error.contains("full path on this computer"), "{path}: {error}");
        assert!(!std::path::Path::new(path).exists(), "{path}");
    }
}

#[test]
fn pmtiles_extract_refuses_invalid_or_incomplete_requests_without_replacing_a_file() {
    let files = Files::new();
    let path = files.path().join("mine.pmtiles");
    std::fs::write(&path, "original").unwrap();
    let (url, sent) = super::serve_ranges(super::extract_fixture());
    let mut s = super::extract_session(Session::new(Project::default()), &url);
    let p = json!({"index":0,"bounds":[0,0,12,45],"minZoom":1,"maxZoom":1,"path":path});
    for (key, bad) in [
        ("bounds", json!([170, 0, -170, 10])),
        ("bounds", json!([0, 86, 10, 89])),
        ("bounds", json!([0, 0, 0, 1])),
        ("minZoom", json!(2)),
        ("minZoom", json!(-1.0)),
        ("minZoom", json!(0.5)),
        ("maxZoom", json!(1.5)),
        ("maxZoom", json!(25.0)),
        ("maxZoom", json!(24)),
        ("path", json!("not.png")),
        ("path", json!(url::Url::from_file_path(&path).unwrap().as_str())),
    ] {
        let mut args = p.clone();
        args[key] = bad;
        assert!(s.run("map.extractTiles", &args).is_err(), "{args}");
    }
    // The archive another layer of the map draws from.
    let open = files.path().join("open.pmtiles");
    std::fs::write(&open, super::extract_fixture()).unwrap();
    s.run("map.addTiles", &json!({"id":"local","name":"Local","url":open})).unwrap();
    let mut args = p.clone();
    args["index"] = json!(null);
    args["name"] = json!("Atlas");
    args["path"] = json!(open);
    let error = s.run("map.extractTiles", &args).unwrap_err();
    assert!(error.contains("the archive of tile layer 'Local'"), "{error}");
    assert_eq!(std::fs::read(&open).unwrap(), super::extract_fixture());
    assert_eq!(sent.load(Ordering::Relaxed), 0);
    let mut data = super::extract_fixture();
    data.pop();
    let mut cut = super::extract_session(Session::new(Project::default()), &super::serve_ranges(data).0);
    assert!(cut.run("map.extractTiles", &p).is_err());
    assert_eq!(std::fs::read(path).unwrap(), b"original");
}

/// The declared background exports these tests list.
fn declared_exports() -> impl Iterator<Item = &'static str> {
    crate::cmd::all()
        .into_iter()
        .filter_map(|spec| matches!(spec.off_the_window, OffTheWindow::Export { .. }).then_some(spec.id))
        .filter(|id| !TESTED_AS_FILE_COMMANDS.contains(id))
}

/// A point layer, a standalone table and a raster, a layout and a report. A field name longer
/// than a Shapefile holds and a NaN, which GeoJSON can't, give exports something to say.
/// `browser` is whether files are downloaded.
fn session(files: &Files, browser: bool) -> Session {
    let mut s = Session::new(Project::default());
    let fields = vec![Field::new("long_attribute_name", FieldType::Text), Field::new("score", FieldType::Double)];
    let mut ds = Dataset::new("Places", GeometryType::Point, fields.clone());
    ds.crs = rustgis_data::raster::Crs::from_epsg(4326);
    ds.push(Some(Geometry::Point(rustgis_data::Coord::new(1.0, 2.0))), vec![Cell::Text("kept".into()), Cell::Float(f64::NAN)]);
    s.map_mut().add_dataset(ds);
    let mut totals = Dataset::new("Totals", GeometryType::None, fields);
    totals.push(None, vec![Cell::Text("a".into()), Cell::Float(1.5)]);
    s.project.add_table(totals);
    let grid = files.path().join("dem.asc");
    std::fs::write(&grid, "ncols 2\nnrows 2\nxllcorner 0\nyllcorner 0\ncellsize 1\n1 2\n3 4\n").unwrap();
    s.run("layer.addData", &json!({"path": grid, "name": "Dem"})).unwrap();
    s.run("layout.new", &json!({"name": "Page", "template": "blank"})).unwrap();
    s.run("report.new", &json!({"layer": "Places", "name": "List"})).unwrap();
    s.queue_gp_files = browser;
    s
}

/// `params` writing to `path`.
fn to(params: &Value, path: &str) -> Value {
    let mut p = params.clone();
    p["path"] = json!(path);
    p
}

/// The notices said since `mark`.
fn said(s: &Session, mark: u64) -> Vec<String> {
    s.notices_since(mark).iter().map(|n| n.text.clone()).collect()
}

/// Takes the one queued download and acknowledges it as the app does: its name, its bytes and
/// the acknowledgment's answer.
fn deliver(s: &mut Session, pending: &Value, error: Option<&str>) -> (String, Vec<u8>, CmdResult) {
    assert_eq!(pending["pending"], true, "{pending}");
    let mut files = s.take_gp_files();
    assert_eq!(files.len(), 1, "{pending}");
    let (id, name, bytes) = files.remove(0);
    assert_eq!(pending["download"].as_u64(), Some(id));
    let answer = s.acknowledge_gp_file(id, error);
    (name, bytes.to_vec(), answer)
}

/// What a picture, or a slideshow of pictures, shows: its text without the pictures' data, and
/// their pixels. A downloaded PNG is compressed otherwise than a written one, so the two are
/// compared by what they decode to.
fn shown(file: &[u8]) -> (String, Vec<crate::render::Pixmap>) {
    let picture = |png: &[u8]| crate::render::Pixmap::decode_png(png).unwrap();
    if file.starts_with(b"\x89PNG") {
        return (String::new(), vec![picture(file)]);
    }
    let mut parts = std::str::from_utf8(file).unwrap().split("data:image/png;base64,");
    let mut text = parts.next().unwrap().to_string();
    let mut pictures = Vec::new();
    for part in parts {
        let (data, after) = part.split_once('"').unwrap();
        pictures.push(picture(&base64::engine::general_purpose::STANDARD.decode(data).unwrap()));
        text.push_str(after);
    }
    (text, pictures)
}

/// Each export command the browser can run downloads the file the desktop writes, under the
/// path's name, and says of it what the desktop says, once the download is taken.
#[test]
fn a_browser_export_by_path_downloads_the_desktops_file_and_says_the_same() {
    // Command, other parameters, file name, and whether two writes of it give the same bytes.
    let cases = [
        ("share.exportTable", json!({"table": "Totals"}), "totals.csv", true),
        ("share.exportTable", json!({"table": "Totals", "limit": 0}), "totals.geojson", true),
        ("share.exportLayer", json!({"layer": "Places"}), "z.geojson", true),
        ("share.exportLayer", json!({"layer": "Places"}), "z.csv", true),
        ("share.exportLayer", json!({"layer": "Places"}), "z.zip", true),
        ("share.exportLayer", json!({"layer": "Places", "crs": "EPSG:3857"}), "z.parquet", true),
        ("share.exportLayer", json!({"layer": "Places"}), "z.FGB", true),
        ("share.exportLayer", json!({"layer": "Places"}), "z.kml", true),
        ("share.exportLayer", json!({"layer": "Places"}), "z.kmz", true),
        ("share.exportLayer", json!({"layer": "Places"}), "z.gpx", true),
        ("share.exportLayer", json!({"layer": "Places", "xy": true}), "z.xlsx", true),
        ("data.convert", json!({"layer": "Places", "format": "wkt"}), "z.txt", true),
        ("data.convert", json!({"layer": "Places", "format": "csv"}), "z.csv", true),
        ("share.exportRaster", json!({"layer": "Dem"}), "dem.tif", true),
        ("share.exportRaster", json!({"layer": "Dem", "cog": true}), "cog.tif", true),
        ("share.exportMap", json!({"width": 64, "height": 64}), "map.png", false),
        ("share.exportMap", json!({"width": 64, "height": 64}), "map.pdf", false),
        ("share.exportMap", json!({"width": 64, "height": 64}), "map.tif", true),
        ("share.exportMap", json!({"width": 64, "height": 64, "cog": true}), "mapcog.tif", true),
        ("layout.export", json!({"layout": "Page", "dpi": 72}), "page.pdf", false),
        ("report.export", json!({"report": "List", "dpi": 72}), "list.pdf", false),
    ];
    // A new export is listed here, or among those refused.
    for command in declared_exports() {
        assert!(cases.iter().any(|c| c.0 == command) || REFUSED.iter().any(|r| r.0 == command), "{command}");
    }
    for (command, params, file, same_bytes) in cases {
        let files = Files::new();
        let mut desktop = session(&files, false);
        let path = files.path().join(file);
        let path = path.to_str().unwrap();
        let mark = desktop.notice_mark();
        let wrote = desktop.run(command, &to(&params, path)).unwrap_or_else(|e| panic!("{command} {file}: {e}"));
        let written = std::fs::read(path).unwrap();
        let folder = format!("{}{}", files.path().display(), std::path::MAIN_SEPARATOR);
        let desktop_said: Vec<String> = said(&desktop, mark).into_iter().map(|n| n.replace(&folder, "")).collect();
        // A layer's export says it was exported, and what its format couldn't hold.
        if command == "share.exportLayer" {
            assert!(desktop_said.contains(&format!("Exported {file}")), "{file}: {desktop_said:?}");
        }
        if file == "z.geojson" {
            assert!(desktop_said.iter().any(|n| n.contains("written as null")), "{desktop_said:?}");
        }
        if file == "z.zip" {
            assert!(desktop_said.iter().any(|n| n.contains("long_attribute_name")), "{desktop_said:?}");
        }

        let mut browser = session(&files, true);
        std::fs::remove_file(path).unwrap();
        let (mark, steps) = (browser.notice_mark(), browser.undo_depth());
        let pending = browser.run(command, &to(&params, file)).unwrap_or_else(|e| panic!("{command} {file}: {e}"));
        assert_eq!(said(&browser, mark), Vec::<String>::new(), "{command} {file}: nothing is said before the download");
        let (name, bytes, answer) = deliver(&mut browser, &pending, None);
        assert_eq!(name, file);
        if same_bytes {
            assert!(bytes == written, "{command} {file}: {} bytes downloaded, {} written", bytes.len(), written.len());
        } else {
            assert_eq!(bytes.get(..4), written.get(..4), "{command} {file}");
            if file.ends_with(".png") {
                assert!(shown(&bytes) == shown(&written), "{command} {file}: other pixels");
            }
        }
        assert_eq!(said(&browser, mark), desktop_said, "{command} {file}");
        let answer = answer.unwrap();
        assert_eq!((&answer["delivered"], &answer["file"]), (&json!(true), &json!(file)), "{answer}");
        for (key, value) in wrote.as_object().unwrap() {
            if key != "path" && (same_bytes || key != "bytes") {
                assert_eq!(&answer[key], value, "{command} {file}: {key}");
            }
        }
        assert_eq!(answer["path"], file);
        assert!(!std::path::Path::new(file).exists(), "{command} {file}: no file is written");
        assert!(browser.project.gp_history.is_empty(), "an export isn't a tool run");
        assert_eq!(browser.undo_depth(), steps, "{command} {file}");
    }
}

/// The reported script: each line's export is downloaded, its losses told to a caller that reads
/// only the answer.
#[test]
fn a_scripts_browser_exports_are_pending_downloads() {
    let files = Files::new();
    let mut s = session(&files, true);
    let script = "share.exportTable {\"table\": \"Totals\", \"path\": \"totals.csv\"}\n\
                  share.exportLayer {\"layer\": \"Places\", \"path\": \"z.geojson\"}";
    let mark = s.notice_mark();
    let ran = s.run("script.run", &json!({"script": script})).unwrap();
    let results: Vec<&Value> = ran["ran"].as_array().unwrap().iter().map(|r| &r["result"]).collect();
    assert_eq!(results.iter().map(|r| &r["file"]).collect::<Vec<_>>(), ["totals.csv", "z.geojson"]);
    let messages = results[1]["messages"].to_string();
    assert!(messages.contains("written as null") && !messages.contains("Exported"), "{messages}");
    assert_eq!(s.take_gp_files().len(), 2);
    assert_eq!(said(&s, mark), Vec::<String>::new());
}

/// What the download's name can't keep of the path is said, once the download is taken; a plain
/// file name says neither.
#[test]
fn a_browser_export_says_when_its_download_is_named_otherwise() {
    let files = Files::new();
    let mut s = session(&files, true);
    for (command, path, file, zipped, folder) in [
        ("share.exportLayer", "z.geojson", "z.geojson", false, false),
        ("share.exportLayer", "z.zip", "z.zip", false, false),
        ("share.exportLayer", "Roads.SHP", "Roads.zip", true, false),
        ("share.exportLayer", "/home/me/out/rows.shp", "rows.zip", true, true),
        ("share.exportTable", "out\\rows.csv", "rows.csv", false, true),
    ] {
        let params = json!({"layer": "Places", "table": "Totals", "path": path});
        let mark = s.notice_mark();
        let pending = s.run(command, &params).unwrap();
        let (name, bytes, _) = deliver(&mut s, &pending, None);
        assert_eq!(name, file, "{path}");
        assert_eq!(bytes.starts_with(b"PK"), file.ends_with(".zip"), "{path}");
        let notices = said(&s, mark);
        let zip_note = format!("{file}: a Shapefile is several files, so the browser downloads them in one .zip");
        let folder_note = format!("{file}: the browser chooses where downloads go, so the folder in '{path}' wasn't used");
        assert_eq!(notices.contains(&zip_note), zipped, "{path}: {notices:?}");
        assert_eq!(notices.contains(&folder_note), folder, "{path}: {notices:?}");
    }
}

/// What the browser can't write: the command, its path, and what its refusal says to do.
const REFUSED: &[(&str, &str, &str)] = &[
    ("share.exportLayer", "z.gpkg", "can't write GeoPackage files; export to .geojson"),
    ("share.exportTable", "rows.gpkg", "can't write GeoPackage files; export to .geojson"),
    ("share.exportLayer", "out/", "this one has none"),
    ("share.exportMap", "..", "this one has none"),
    ("offline.package", "site.rgisfield", "use Package for the Field on the ribbon"),
    ("map.exportOrbit", "spin.gif", "the web app can't export an orbit; open the project in the desktop app"),
    ("map.exportBlock", "block.glb", "the web app can't export a block; open the project in the desktop app"),
    ("animation.export", "a.zip", "exporting animations needs the desktop app"),
    ("source.publish", "unused", "publish from the desktop app"),
    ("pg.exportLayer", "unused", "PostGIS databases are edited in the desktop app"),
    ("stac.download", "unused", "download STAC assets in the desktop app"),
    ("share.analyzeGeoLens", "unused", "publishing to GeoLens runs in the desktop app"),
    ("share.publishGeoLens", "unused", "publishing to GeoLens runs in the desktop app"),
];

/// What the browser can't write is refused before anything is made, saying how to export instead.
#[test]
fn what_the_browser_cant_write_is_refused_up_front() {
    let files = Files::new();
    let mut s = session(&files, true);
    // A layer read from a file, which Publish to Source writes back to.
    let filed = files.path().join("filed.geojson");
    std::fs::write(&filed, r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"a":1},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#).unwrap();
    s.run("layer.addData", &json!({"path": filed, "name": "Filed"})).unwrap();
    for &(command, path, why) in REFUSED {
        let areas = s.project.offline_areas.len();
        let layer = if command == "source.publish" { "Filed" } else { "Places" };
        let params = json!({"layer": layer, "table": "Totals", "name": "Site", "path": path, "frames": 1, "width": 64, "height": 64});
        let params = if command == "source.publish" { json!({"layer": layer}) } else { params };
        let e = s.run(command, &params).unwrap_err();
        assert!(e.contains(why), "{command} {path}: {e}");
        assert_eq!(s.project.offline_areas.len(), areas);
        assert!(s.take_gp_files().is_empty());
        assert!(!std::path::Path::new(path).is_file(), "{command}: no file is written");
    }
}

/// A raster layer `name` of `bands` bands, and the GeoTIFF of its first one.
fn raster(name: &str, bands: usize) -> (rustgis_data::raster::Raster, Vec<u8>) {
    let transform = rustgis_data::raster::GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
    let r = rustgis_data::raster::Raster::new(
        name,
        2,
        2,
        vec![vec![1.0, 2.0, 3.0, 4.0]; bands],
        transform,
        rustgis_data::raster::Crs::LonLat,
        None,
        rustgis_data::raster::ColorHint::Gray,
        "Float32",
    )
    .unwrap();
    let tif = rustgis_data::raster::geotiff::write(&r, 0).unwrap();
    (r, tif)
}

/// A pending export doesn't claim its file is exported, whatever follows that claim in what the
/// file says; what it leaves out is still in the answer, and the claim is made on delivery.
#[test]
fn a_pending_raster_export_says_what_it_leaves_out_but_not_that_it_is_exported() {
    let files = Files::new();
    let mut s = session(&files, true);
    let (r, tif) = raster("Bands", 2);
    s.map_mut().add_raster("Bands", rustgis_map::RasterLayer::from_bytes(r, "bands.tif", tif));
    for (layer, file, lossy) in [("Bands", "bands.tif", true), ("Dem", "dem.tif", false)] {
        let mark = s.notice_mark();
        let pending = s.run("share.exportRaster", &json!({"layer": layer, "path": file})).unwrap();
        let messages: Vec<&str> = pending["messages"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert!(!messages.iter().any(|m| m.contains("Exported")), "{messages:?}");
        if lossy {
            assert_eq!(messages.len(), 1, "{messages:?}");
            assert!(messages[0].starts_with("bands.tif; 1 of its 2 bands written"), "{messages:?}");
        } else {
            assert_eq!(messages, Vec::<&str>::new());
        }
        deliver(&mut s, &pending, None).2.unwrap();
        let notices = said(&s, mark);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].starts_with(&format!("Exported {file}")), "{notices:?}");
        assert_eq!(notices[0].contains("1 of its 2 bands written"), lossy, "{notices:?}");
    }
}

/// A raster a command made is downloaded from the file its layer holds, with no second copy.
#[test]
fn a_raster_download_shares_the_layers_file() {
    let files = Files::new();
    let mut s = session(&files, true);
    let (r, tif) = raster("Made", 1);
    let id = s.map_mut().add_raster("Made", rustgis_map::RasterLayer::from_written(r, "made.tif", tif));
    let held = s.map().layer(id).unwrap().raster.as_ref().unwrap().written_file().unwrap().clone();
    s.run("share.exportRaster", &json!({"layer": "Made", "path": "made.tif"})).unwrap();
    let downloads = s.take_gp_files();
    assert_eq!(downloads.len(), 1);
    assert_eq!(downloads[0].2.as_ptr(), held.as_ptr(), "the layer's own bytes are handed over");
}

/// A source read in place which says it holds `count` features, or gives a row of `text` bytes,
/// as a large layer does, and notes whether it was read.
struct Large {
    info: SourceInfo,
    inner: Box<dyn FeatureSource>,
    text: usize,
    chunks: bool,
    read: Arc<AtomicBool>,
}

impl Large {
    /// The row of `text` bytes: its room is reserved, not filled.
    fn row(&self) -> Feature {
        let mut text = String::with_capacity(self.text);
        text.push('x');
        Feature::new(1, Some(Geometry::Point(rustgis_data::Coord::new(1.0, 2.0))), vec![Cell::Text(text)])
    }
}

impl FeatureSource for Large {
    fn info(&self) -> &SourceInfo {
        &self.info
    }

    /// The whole source in one read, as one that can't be read a chunk at a time answers.
    fn read(&self, req: &Request) -> rustgis_data::Result<Batch> {
        self.read.store(true, Ordering::Relaxed);
        if self.text == 0 {
            return self.inner.read(req);
        }
        Ok(Batch { features: vec![self.row()], matched: 1, complete: true, ..Batch::default() })
    }

    fn visits_chunks(&self) -> bool {
        self.chunks
    }

    /// The large row as one chunk, else the small file's rows.
    fn visit_chunks(
        &self,
        extent: Option<rustgis_geom::Extent>,
        bytes: usize,
        visit: &mut dyn FnMut(Vec<Feature>) -> rustgis_data::Result<()>,
    ) -> rustgis_data::Result<Batch> {
        self.read.store(true, Ordering::Relaxed);
        if self.text == 0 {
            return self.inner.visit_chunks(extent, bytes, visit);
        }
        visit(vec![self.row()])?;
        Ok(Batch { matched: 1, complete: true, ..Batch::default() })
    }
}

/// Adds layer `name`, read in place from a [`Large`] source; gives whether it has been read.
fn streamed(s: &mut Session, name: &str, count: Option<u64>, text: usize, chunks: bool) -> Arc<AtomicBool> {
    let mut ds = Dataset::new(name, GeometryType::Point, vec![Field::new("a", FieldType::Text)]);
    ds.push(Some(Geometry::Point(rustgis_data::Coord::new(1.0, 2.0))), vec![Cell::Text("kept".into())]);
    let bytes = Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
    let inner = rustgis_data::source::open_shared("large.fgb", bytes.clone(), None).unwrap();
    let mut info = inner.info().clone();
    info.count = count;
    let read = Arc::new(AtomicBool::new(false));
    let source = Large { info, inner, text, chunks, read: read.clone() };
    let source = rustgis_map::source::SourceLayer::from_bytes("large.fgb", bytes, None, Box::new(source));
    let mut layer = rustgis_map::Layer::new_streamed(s.map().layers.len() as u32 + 10, source);
    layer.name = name.into();
    s.map_mut().layers.push(layer);
    read
}

/// A layer read in place too large to hold while its download is made is refused: before any of
/// it is read when its source says how many features it holds, else as soon as what is read
/// passes the limit. A small one downloads.
#[test]
fn a_browser_export_of_a_large_streamed_layer_is_refused() {
    let files = Files::new();
    let mut s = session(&files, true);
    // Name, count the source says, bytes of its row, read a chunk at a time, read before refusal.
    let cases = [
        ("Many", Some(10_000_000), 0, true, false),
        ("ManyAtOnce", Some(10_000_000), 0, false, false),
        ("Heavy", None, 300 << 20, true, true),
        ("HeavyAtOnce", Some(1), 300 << 20, false, true),
    ];
    for (layer, count, text, chunks, reads) in cases {
        for (command, params, file) in [
            ("share.exportLayer", json!({"layer": layer}), "z.geojson"),
            ("data.convert", json!({"layer": layer, "format": "csv"}), "z.csv"),
            ("share.webLayer", json!({"layer": layer}), "z.zip"),
        ] {
            let read = streamed(&mut s, layer, count, text, chunks);
            let e = s.run(command, &to(&params, file)).unwrap_err();
            assert!(e.contains(layer) && e.contains("more than the 256 MiB"), "{command} {layer}: {e}");
            assert!(e.contains("Make Layer From Selected Features") && e.contains("desktop app"), "{e}");
            assert_eq!(read.load(Ordering::Relaxed), reads, "{command} {layer}");
            assert!(s.take_gp_files().is_empty());
            s.map_mut().layers.retain(|l| l.name != layer);
        }
    }
    for chunks in [true, false] {
        let layer = format!("Small{chunks}");
        streamed(&mut s, &layer, Some(1), 0, chunks);
        let mark = s.notice_mark();
        let pending = s.run("share.exportLayer", &json!({"layer": layer, "path": "small.geojson"})).unwrap();
        let (_, bytes, _) = deliver(&mut s, &pending, None);
        assert!(String::from_utf8_lossy(&bytes).contains("kept"));
        assert_eq!(said(&s, mark), ["Exported small.geojson"]);
    }
}

/// A share of several layers read in place holds them to one limit together: two that fit one at
/// a time are refused, naming the second, and nothing waits to be downloaded.
#[test]
fn a_browser_share_of_several_streamed_layers_is_held_to_one_limit() {
    let files = Files::new();
    let mut s = session(&files, true);
    for layer in ["First", "Second"] {
        streamed(&mut s, layer, None, 140 << 20, true);
    }
    for command in ["share.webMap", "share.geodataService"] {
        let e = s.run(command, &json!({"path": "shared.zip"})).unwrap_err();
        assert!(e.contains("with the layers read before it") && e.contains("more than the 256 MiB"), "{command}: {e}");
        assert!(s.take_gp_files().is_empty(), "{command}");
    }
}

/// Every export command that downloads, over the limit (a stand-in of ten bytes): its
/// writer stops once the file passes it, nothing waits to be downloaded, and the refusal says
/// how to export. A picture's size is bounded by its pixels, so a PNG, an SVG, and the file a
/// raster layer already holds are refused once made. Under the limit, each downloads.
#[test]
fn a_browser_export_over_the_limit_is_stopped_as_it_is_made() {
    const STOPPED: &str = "stopped once the file passed";
    const MADE: &str = "more than the 1 MiB a command can download";
    let cases = [
        ("share.exportTable", json!({"table": "Totals"}), "t.csv", STOPPED),
        ("share.exportTable", json!({"table": "Totals"}), "t.geojson", STOPPED),
        ("share.exportLayer", json!({"layer": "Places"}), "z.geojson", STOPPED),
        ("share.exportLayer", json!({"layer": "Places"}), "z.csv", STOPPED),
        ("share.exportLayer", json!({"layer": "Places"}), "z.parquet", STOPPED),
        ("share.exportLayer", json!({"layer": "Places"}), "z.kml", STOPPED),
        ("share.exportLayer", json!({"layer": "Places"}), "z.kmz", STOPPED),
        ("share.exportLayer", json!({"layer": "Places"}), "z.gpx", STOPPED),
        ("share.exportLayer", json!({"layer": "Places"}), "z.zip", STOPPED),
        ("data.convert", json!({"layer": "Places", "format": "geojson"}), "z.geojson", STOPPED),
        ("data.convert", json!({"layer": "Places", "format": "csv"}), "z.csv", STOPPED),
        ("data.convert", json!({"layer": "Places", "format": "kml"}), "z.kml", STOPPED),
        ("data.convert", json!({"layer": "Places", "format": "gpx"}), "z.gpx", STOPPED),
        ("data.convert", json!({"layer": "Places", "format": "wkt"}), "z.txt", STOPPED),
        ("share.exportRaster", json!({"layer": "Dem"}), "dem.tif", STOPPED),
        ("share.exportRaster", json!({"layer": "Dem", "cog": true}), "cog.tif", STOPPED),
        ("share.exportMap", json!({"width": 64, "height": 64}), "map.tif", STOPPED),
        ("share.exportMap", json!({"width": 64, "height": 64, "cog": true}), "mapcog.tif", STOPPED),
        ("layout.export", json!({"layout": "Page", "dpi": 72}), "page.pdf", STOPPED),
        ("report.export", json!({"report": "List", "dpi": 72}), "list.pdf", STOPPED),
        ("share.exportMap", json!({"width": 64, "height": 64}), "map.png", STOPPED),
        ("layout.export", json!({"layout": "Page", "dpi": 72}), "page.png", STOPPED),
        ("layout.export", json!({"layout": "Page", "dpi": 72}), "page.svg", STOPPED),
        ("report.export", json!({"report": "List", "dpi": 72}), "list.png", STOPPED),
        ("share.exportRaster", json!({"layer": "Made"}), "made.tif", MADE),
    ];
    for command in declared_exports() {
        assert!(cases.iter().any(|c| c.0 == command) || REFUSED.iter().any(|r| r.0 == command), "{command}");
    }
    let files = Files::new();
    let mut s = session(&files, true);
    let (r, tif) = raster("Made", 1);
    s.map_mut().add_raster("Made", rustgis_map::RasterLayer::from_written(r, "made.tif", tif));
    for (command, params, file, refusal) in cases {
        s.download_cap = Some(10);
        let e = s.run(command, &to(&params, file)).unwrap_err();
        assert!(e.contains(file) && e.contains(refusal) && e.contains("make a smaller file"), "{command} {file}: {e}");
        assert!(e.contains("desktop app"), "{e}");
        assert!(s.take_gp_files().is_empty(), "{command} {file}");
        s.download_cap = Some(1 << 20);
        let pending = s.run(command, &to(&params, file)).unwrap_or_else(|e| panic!("{command} {file}: {e}"));
        let (_, bytes, answer) = deliver(&mut s, &pending, None);
        assert!(!bytes.is_empty() && bytes.len() <= 1 << 20, "{command} {file}: {}", bytes.len());
        answer.unwrap();
    }
}

/// A picture or a document is held to the room as it is made, not compared with it once made: a
/// room a little under its size is refused as every export stopped there is. A picture's size
/// is room enough for it.
#[test]
fn a_browser_picture_or_document_past_its_room_is_stopped_as_it_is_made() {
    let files = Files::new();
    let mut s = items(&files, true);
    // Command, other parameters, file name, and how far under its size the room is set: two
    // writes of a PDF may differ by a few bytes.
    let cases = [
        ("share.exportMap", json!({"width": 64, "height": 64}), "map.png", 1),
        ("layout.export", json!({"layout": "Page", "dpi": 72}), "page.png", 1),
        ("layout.export", json!({"layout": "Page", "dpi": 72}), "page.svg", 1),
        ("layout.export", json!({"layout": "Page", "dpi": 72}), "page.pdf", 64),
        ("report.export", json!({"report": "List", "dpi": 72}), "list.png", 1),
        ("report.export", json!({"report": "List", "dpi": 72}), "list.pdf", 64),
        ("presentation.export", json!({"dpi": 48}), "s.png", 1),
        ("presentation.export", json!({"dpi": 48}), "s.html", 1),
        ("presentation.export", json!({"dpi": 48}), "s.pdf", 64),
    ];
    let mut failed = Vec::new();
    for (command, params, file, under) in cases {
        let export = |s: &mut Session, cap: Option<usize>| {
            s.download_cap = cap;
            s.run(command, &to(&params, file))
        };
        let pending = export(&mut s, None).unwrap_or_else(|e| panic!("{command} {file}: {e}"));
        let (_, whole, answer) = deliver(&mut s, &pending, None);
        answer.unwrap();
        let e = export(&mut s, Some(whole.len() - under)).unwrap_err();
        if !(e.contains(file) && e.contains("stopped once the file passed")) {
            failed.push(e);
        }
        assert!(s.take_gp_files().is_empty(), "{command} {file}");
        // A PDF is also held to what its pages take before they are written, which may be more.
        if under == 1 {
            let pending = export(&mut s, Some(whole.len())).unwrap_or_else(|e| panic!("{command} {file}: {e}"));
            deliver(&mut s, &pending, None).2.unwrap();
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// The limit is what the downloads waiting leave of it: an export that would fit by itself is
/// refused, saying what is waiting, and a full queue is refused before anything is made.
#[test]
fn a_browser_export_is_held_to_what_the_waiting_downloads_leave() {
    let files = Files::new();
    let mut s = session(&files, true);
    let table = |path: &str| json!({"table": "Totals", "path": path});
    s.run("share.exportTable", &table("first.csv")).unwrap();
    let first = s.file_outputs.iter().filter_map(|f| f.bytes.as_ref()).map(|b| b.len()).sum::<usize>();
    s.download_cap = Some(first * 2 - 1);
    let e = s.run("share.exportTable", &table("second.csv")).unwrap_err();
    assert!(e.contains("second.csv: stopped once the file passed") && e.contains("already waiting"), "{e}");
    assert!(e.contains("split the task"), "{e}");
    s.download_cap = Some(first * 2);
    s.run("share.exportTable", &table("second.csv")).unwrap();
    let e = s.run("share.exportTable", &table("third.csv")).unwrap_err();
    assert!(e.contains("file export queue limit reached"), "{e}");
    assert_eq!(s.take_gp_files().len(), 2);
}

/// A project a command replaces keeps its downloads waiting until the command ends, in case it
/// is given back, and they count against the limit: an export in the new project can't pass it.
#[test]
fn downloads_put_aside_with_a_replaced_project_count_against_the_limit() {
    let files = Files::new();
    let mut s = session(&files, true);
    let script = "project.new\nshare.exportMap {\"width\": 64, \"height\": 64, \"path\": \"later.png\"}";
    // What the new project's map comes to by itself.
    let mut alone = session(&files, true);
    alone.run("script.run", &json!({"script": script})).unwrap();
    let map = alone.take_gp_files().iter().map(|f| f.2.len()).sum::<usize>();
    s.run("share.exportTable", &json!({"table": "Totals", "path": "totals.csv"})).unwrap();
    // Room for either file, not both.
    s.download_cap = Some(s.waiting_download_bytes() + map - 1);
    let e = s.run("script.run", &json!({"script": script})).unwrap_err();
    assert!(e.contains("share.exportMap"), "{e}");
    let waiting: Vec<String> = s.take_gp_files().into_iter().map(|f| f.1).collect();
    assert_eq!(waiting, ["totals.csv"]);
}

/// An export queued in a project a command opened, before that command fails, is said to be
/// dropped; one that waited in the project given back still waits.
#[test]
fn a_failed_commands_export_from_a_project_it_opened_is_said_dropped() {
    let files = Files::new();
    let mut s = session(&files, true);
    s.run("share.exportTable", &json!({"table": "Totals", "path": "totals.csv"})).unwrap();
    let mark = s.notice_mark();
    let script = "project.new\nshare.exportMap {\"width\": 64, \"height\": 64, \"path\": \"later.png\"}\nno.suchCommand";
    s.run("script.run", &json!({"script": script})).unwrap_err();
    let dropped: Vec<String> = said(&s, mark).into_iter().filter(|n| n.contains("not downloaded")).collect();
    assert_eq!(dropped, ["1 file(s) not downloaded, as the command that made them failed: later.png"]);
    let waiting: Vec<String> = s.take_gp_files().into_iter().map(|f| f.1).collect();
    assert_eq!(waiting, ["totals.csv"]);
}

/// A download the browser refuses is an error, and nothing says the file was exported.
#[test]
fn a_browser_export_not_taken_is_not_said_to_be_exported() {
    let files = Files::new();
    let mut s = session(&files, true);
    let pending = s.run("share.exportLayer", &json!({"layer": "Places", "path": "z.geojson"})).unwrap();
    let mark = s.notice_mark();
    let (_, _, answer) = deliver(&mut s, &pending, Some("download blocked"));
    assert_eq!(answer.unwrap()["delivered"], false);
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].error && notices[0].text == "download blocked", "{notices:?}");
    assert!(s.project.gp_history.is_empty());
}

/// A queued download dropped by a later failure, or by another project replacing its own, is
/// said, an export's and a tool output's each in a notice of its own: the desktop would have
/// written the file by then, and a tool's run is recorded only once its file is delivered. A run
/// that keeps them says nothing.
#[test]
fn a_browser_download_dropped_before_it_is_offered_is_said() {
    let export = "share.exportTable {\"table\": \"Totals\", \"path\": \"totals.csv\"}";
    let tool = "gp.run {\"tool\": \"rasterToPmtiles\", \"params\": {\"input\": \"Dem\", \"minZoom\": 0, \"maxZoom\": 0}}";
    let expected = |queued: &[&str], why: &str| {
        let mut notices = Vec::new();
        if queued.contains(&export) {
            notices.push(format!("1 file(s) not downloaded, {why}: totals.csv"));
        }
        if queued.contains(&tool) {
            notices.push(format!(
                "1 tool output file(s) not downloaded, {why}, so their runs aren't in the geoprocessing history: Dem.pmtiles"
            ));
        }
        notices
    };
    let dropped = |s: &Session, mark: u64| -> Vec<String> { said(s, mark).into_iter().filter(|n| n.contains("not downloaded")).collect() };
    for queued in [&[export][..], &[tool], &[export, tool]] {
        for (then, why) in [
            ("map.zoomFull", None),
            ("no.suchCommand", Some("as the command that made them failed")),
            ("project.new", Some("as another project replaced theirs first")),
        ] {
            let files = Files::new();
            let mut s = session(&files, true);
            let mark = s.notice_mark();
            let ran = s.run("script.run", &json!({"script": format!("{}\n{then}", queued.join("\n"))}));
            assert_eq!(ran.is_ok(), then != "no.suchCommand", "{ran:?}");
            let notices = why.map(|why| expected(queued, why)).unwrap_or_default();
            assert_eq!(dropped(&s, mark), notices, "{queued:?}, {then}");
            assert_eq!(s.take_gp_files().len(), if why.is_none() { queued.len() } else { 0 }, "{queued:?}, {then}");
            assert!(s.project.gp_history.is_empty(), "no run is recorded before delivery");
        }
        // Replaced by itself, between the command and the frame that would offer the file.
        let files = Files::new();
        let mut s = session(&files, true);
        s.run("script.run", &json!({"script": queued.join("\n")})).unwrap();
        let mark = s.notice_mark();
        s.run("project.new", &json!({})).unwrap();
        assert_eq!(dropped(&s, mark), expected(queued, "as another project replaced theirs first"), "{queued:?}");
    }
}

/// [`session`] with an item of every kind a command saves, and a field name long enough that a
/// template and a package have something to leave out.
pub(super) fn items(files: &Files, browser: bool) -> Session {
    let mut s = session(files, false);
    s.run("layer.addDataBytes", &json!({"fileName": "scene.tif", "data": super::two_class_b64()})).unwrap();
    let square = |class: &str, x: f64| {
        json!({"type": "Feature", "properties": {"class": class}, "geometry": {"type": "Polygon",
            "coordinates": [[[x, 45.002], [x + 0.013, 45.002], [x + 0.013, 45.035], [x, 45.035], [x, 45.002]]]}})
    };
    let training = json!({"type": "FeatureCollection", "features": [square("water", 10.002), square("field", 10.025)]});
    s.run("layer.addDataText", &json!({"fileName": "training.geojson", "text": training.to_string()})).unwrap();
    for (command, params) in [
        (
            "dl.train",
            json!({"layer": "scene", "training": "training", "classField": "class", "bands": [1, 2], "epochs": 3, "model": "cover"}),
        ),
        ("task.new", json!({"name": "Steps", "steps": [{"title": "Zoom", "command": "map.zoomFull"}]})),
        ("bookmark.add", json!({"name": "Home"})),
        ("style.new", json!({"layer": "Places", "name": "Dots"})),
        ("ramp.add", json!({"name": "Mine", "format": "clr", "text": "0 0 0 0\n1 255 255 255\n"})),
        ("gp.run", json!({"tool": "buffer", "params": {"input": "Places", "distance": 100}})),
        ("presentation.new", json!({"name": "Slides"})),
        ("presentation.mapPage", json!({})),
        ("notebook.new", json!({"name": "Notes"})),
        ("model.new", json!({"name": "Ring", "steps": [{"tool": "buffer", "params": {"input": "Places", "distance": 5}}]})),
        (
            "data.relate",
            json!({"name": "Kin", "origin": "training", "originKey": "class", "destination": "training", "destinationKey": "class"}),
        ),
    ] {
        s.run(command, &params).unwrap_or_else(|e| panic!("{command}: {e}"));
    }
    // One layer in view for the commands that act on the active one.
    s.active_layer = s.map().layer_by_name("Places").map(|l| l.id);
    s.queue_gp_files = browser;
    s
}

/// The line that says a file is out, which differs between the desktop and a download.
fn says_it_is_out(notice: &str) -> bool {
    ["Saved ", "Exported ", "Shared ", "Download offered: "].iter().any(|start| notice.starts_with(start))
}

/// The commands that save, package or share a file: command, other parameters, file name, and
/// whether two writes of it give the same bytes.
fn file_cases() -> Vec<(&'static str, Value, &'static str, bool)> {
    vec![
        ("map.save", json!({}), "m.rgismap", true),
        ("map.package", json!({}), "m.rgismpk", true),
        ("map.package", json!({"mobile": true}), "mobile.rgismpk", true),
        ("layer.save", json!({"layer": "Places"}), "l.rgislyr", true),
        ("style.save", json!({}), "s.rgisstyle", true),
        ("raster.saveCurve", json!({"layer": "scene"}), "c.acv", true),
        ("ramp.save", json!({}), "r.rgisramp", true),
        ("project.saveTemplate", json!({}), "t.rgistemplate", false),
        ("project.newTemplate", json!({"name": "Mine"}), "n.rgistemplate", false),
        ("project.package", json!({}), "p.rgispkg", false),
        ("gp.package", json!({}), "g.rgisgpk", false),
        ("task.save", json!({"task": "Steps"}), "k.rgistask", true),
        ("bookmark.save", json!({}), "b.rgisbookmarks", true),
        ("layout.save", json!({"layout": "Page"}), "l.rgislayout", true),
        ("report.save", json!({"report": "List"}), "r.rgisreport", true),
        ("report.saveTemplate", json!({"report": "List"}), "r.rgisrpttemplate", true),
        ("presentation.save", json!({}), "s.rgispres", true),
        ("presentation.export", json!({}), "s.html", false),
        ("presentation.export", json!({"dpi": 48}), "s.pdf", false),
        ("presentation.export", json!({"dpi": 48}), "s.png", false),
        ("notebook.save", json!({}), "n.rgisnb", true),
        ("notebook.save", json!({}), "n.ipynb", true),
        ("model.export", json!({"name": "Ring"}), "ring.model.json", true),
        ("dl.package", json!({"model": "cover"}), "c.rgisdlpk", false),
        ("imagery.mesh", json!({"layer": "Dem"}), "dem.obj", true),
        ("imagery.hostedImagery", json!({"layer": "scene", "maxZoom": 8}), "tiles.zip", false),
        ("share.export3d", json!({"layer": "Places"}), "p.obj", true),
        ("share.export3d", json!({"layer": "training"}), "t.stl", true),
        ("share.webMap", json!({}), "map.html", false),
        ("share.webLayer", json!({"layer": "Places"}), "layer.zip", false),
        ("share.webStyle", json!({"layer": "Places"}), "style.json", true),
        ("share.locator", json!({"layer": "Places"}), "find.rgisloc", true),
        ("share.geodataService", json!({}), "data.zip", false),
        ("share.webTool", json!({"model": "Ring"}), "tool.rgistool", true),
        ("share.webScene", json!({}), "scene.gltf", false),
        ("share.linkChart", json!({}), "chart.html", true),
    ]
}

/// Two writes of a file whose ids or times differ hold the same: a zip the same entries, JSON the
/// same members and as many items, and anything else as many bytes.
fn assert_same_shape(a: &[u8], b: &[u8], what: &str) {
    fn same(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Object(a), Value::Object(b)) => a.len() == b.len() && a.iter().all(|(k, v)| b.get(k).is_some_and(|w| same(v, w))),
            (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(v, w)| same(v, w)),
            (a, b) => std::mem::discriminant(a) == std::mem::discriminant(b),
        }
    }
    if b.starts_with(b"PK") {
        let (a, b) = (rustgis_data::zip::read(a).unwrap(), rustgis_data::zip::read(b).unwrap());
        let names = |z: &[(String, Vec<u8>)]| z.iter().map(|(name, _)| name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&a), names(&b), "{what}");
        for ((name, a), (_, b)) in a.iter().zip(&b) {
            assert_same_shape(a, b, &format!("{what}: {name}"));
        }
    } else if let Ok(b) = serde_json::from_slice::<Value>(b) {
        assert!(same(&serde_json::from_slice(a).unwrap(), &b), "{what}");
    } else {
        assert_eq!(a.len(), b.len(), "{what}");
    }
}

/// What is said while a file is made counts in full however much of it there is: the queue keeps
/// the latest 200 and counts the rest.
#[test]
fn every_notice_held_for_a_download_is_relayed() {
    let mut s = Session::new(Project::default());
    let ((), held) = s.holding_notices(|s| (0..250).for_each(|k| s.notify(format!("note {k}"), false)));
    let mark = s.notice_mark();
    for notice in held {
        s.relay_notice(notice);
    }
    assert_eq!(s.notice_mark() - mark, 250);
}

/// Each command that saves, packages or shares a file downloads, under the path's name, the file
/// the desktop writes, and says of it what the desktop says, once the download is taken.
#[test]
fn a_browser_file_command_downloads_the_desktops_file_and_says_the_same() {
    let mut lossy = 0;
    for (command, params, file, same_bytes) in file_cases() {
        let files = Files::new();
        let mut desktop = items(&files, false);
        let path = files.path().join(file);
        let path = path.to_str().unwrap();
        let mark = desktop.notice_mark();
        desktop.run(command, &to(&params, path)).unwrap_or_else(|e| panic!("{command} {file}: {e}"));
        let written = std::fs::read(path).unwrap();
        let folder = format!("{}{}", files.path().display(), std::path::MAIN_SEPARATOR);
        let mut desktop_said: Vec<String> =
            said(&desktop, mark).into_iter().map(|n| n.replace(&folder, "")).filter(|n| !says_it_is_out(n)).collect();
        desktop_said.sort();
        lossy += usize::from(!desktop_said.is_empty());

        let mut browser = items(&files, true);
        std::fs::remove_file(path).unwrap();
        let (mark, steps) = (browser.notice_mark(), browser.undo_depth());
        let pending = browser.run(command, &to(&params, file)).unwrap_or_else(|e| panic!("{command} {file}: {e}"));
        assert_eq!(said(&browser, mark), Vec::<String>::new(), "{command} {file}: nothing is said before the download");
        let messages: Vec<&str> = pending["messages"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        for note in &desktop_said {
            assert!(messages.contains(&note.as_str()), "{command} {file}: {note} not in {messages:?}");
        }
        let (name, bytes, answer) = deliver(&mut browser, &pending, None);
        assert_eq!(name, file);
        if same_bytes {
            assert!(bytes == written, "{command} {file}: {} bytes downloaded, {} written", bytes.len(), written.len());
        } else if file.ends_with(".png") || file == "s.html" {
            assert!(shown(&bytes) == shown(&written), "{command} {file}: other pictures or text");
        } else {
            assert_same_shape(&bytes, &written, &format!("{command} {file}"));
        }
        let (out, mut rest): (Vec<_>, Vec<_>) = said(&browser, mark).into_iter().partition(|n| says_it_is_out(n));
        rest.sort();
        assert_eq!(out.len(), 1, "{command} {file}: {out:?}");
        assert!(out[0].contains(file), "{command} {file}: {out:?}");
        assert_eq!(rest, desktop_said, "{command} {file}");
        let answer = answer.unwrap();
        assert_eq!((&answer["delivered"], &answer["file"]), (&json!(true), &json!(file)), "{answer}");
        assert!(!std::path::Path::new(file).exists(), "{command} {file}: no file is written");
        assert_eq!(browser.undo_depth(), steps, "{command} {file}");
        assert!(browser.project.shared.is_empty(), "{command}: a download isn't a shared item");
    }
    // Some of these leave something out, so the comparison above has notices to compare.
    assert!(lossy >= 3, "{lossy}");
}

/// Every command that saves, packages or shares a file, over the limit (a stand-in of ten
/// bytes), is stopped as the file is made: nothing waits to be downloaded, and the refusal says
/// what to do. A mobile package is refused before the copies it simplifies are made. Under the
/// limit, each downloads.
#[test]
fn a_browser_file_command_over_the_limit_is_stopped_as_it_is_made() {
    const STOPPED: &str = "stopped once the file passed";
    let files = Files::new();
    let mut s = items(&files, true);
    let mut cases = file_cases();
    cases.extend([
        ("project.save", json!({}), "p.rgis", false),
        ("project.saveAs", json!({}), "q.rgis", false),
        ("project.exportLog", json!({}), "log.csv", false),
    ]);
    for (command, params, file, _) in cases {
        s.download_cap = Some(10);
        let e = s.run(command, &to(&params, file)).unwrap_err();
        if file == "mobile.rgismpk" {
            assert!(e.contains("simplifying it takes a copy") && e.contains("desktop app"), "{command} {file}: {e}");
        } else {
            assert!(e.contains(file) && e.contains(STOPPED) && e.contains("make a smaller file"), "{command} {file}: {e}");
        }
        assert!(s.take_gp_files().is_empty(), "{command} {file}");
        s.download_cap = Some(8 << 20);
        let pending = s.run(command, &to(&params, file)).unwrap_or_else(|e| panic!("{command} {file}: {e}"));
        let (_, bytes, answer) = deliver(&mut s, &pending, None);
        assert!(!bytes.is_empty() && bytes.len() <= 8 << 20, "{command} {file}: {}", bytes.len());
        answer.unwrap();
    }
}

/// A time animation is offered to save where files are (a phone; the browser build has no encoder).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_time_animation_is_offered_as_a_download() {
    let files = Files::new();
    let mut s = items(&files, true);
    s.run("time.set", &json!({"dates": ["2001-01-01", "2001-02-01"], "date": "2001-01-01"})).unwrap();
    let pending = s.run("time.export", &json!({"path": "steps.zip", "width": 64, "height": 64})).unwrap();
    let (name, bytes, answer) = deliver(&mut s, &pending, None);
    assert!(name.ends_with("steps.zip") && bytes.starts_with(b"PK"), "{name}");
    assert_eq!(answer.unwrap()["frames"], 2);
}

/// An item the interface downloads itself (the ribbon's save buttons) is held to the same room as
/// the command that saves it, and takes none of the queue's places.
#[test]
fn a_browser_item_over_the_limit_is_stopped_as_it_is_made() {
    let files = Files::new();
    let mut s = items(&files, true);
    for (kind, params) in [
        ("map", json!({})),
        ("layer", json!({"layer": "Places"})),
        ("styles", json!({})),
        ("ramps", json!({})),
        ("template", json!({})),
        ("projectPackage", json!({})),
        ("mapPackage", json!({})),
        ("mobilePackage", json!({})),
        ("gpPackage", json!({})),
        ("bookmarks", json!({})),
        ("task", json!({"task": "Steps"})),
        ("report", json!({"report": "List"})),
        ("presentation", json!({})),
        ("notebook", json!({})),
        ("obj", json!({"layer": "Places"})),
        ("stl", json!({"layer": "training"})),
        ("webMap", json!({})),
        ("webLayer", json!({"layer": "Places"})),
        ("fieldPackage", json!({})),
    ] {
        s.download_cap = Some(10);
        let e = crate::cmd::items::item_output(&mut s, kind, &params).unwrap_err();
        // Refused before the copies it simplifies are made.
        let said = if kind == "mobilePackage" { "simplifying it takes a copy" } else { "stopped once the file passed" };
        assert!(e.contains(said) && e.contains("desktop app"), "{kind}: {e}");
        s.download_cap = None;
        let (_, bytes, _) = crate::cmd::items::item_output(&mut s, kind, &params).unwrap_or_else(|e| panic!("{kind}: {e}"));
        assert!(!bytes.is_empty() && s.take_gp_files().is_empty(), "{kind}");
    }
}

/// Where the file has no limit, neither has the read of a layer read in place, for an export or a
/// share.
#[test]
fn a_read_for_a_download_without_a_limit_has_none() {
    let files = Files::new();
    let mut s = session(&files, false);
    streamed(&mut s, "Many", Some(10_000_000), 0, true);
    for (command, file) in [("share.exportLayer", "z.geojson"), ("share.webLayer", "z.zip")] {
        let params = json!({"layer": "Many", "path": file});
        s.offer_files(Some(crate::cmd::exports::MAX_DOWNLOAD_BYTES));
        let e = s.run(command, &params).unwrap_err();
        assert!(e.contains("more than the 256 MiB"), "{command}: {e}");
        s.offer_files(Some(crate::cmd::exports::NO_DOWNLOAD_LIMIT));
        let pending = s.run(command, &params).unwrap_or_else(|e| panic!("{command}: {e}"));
        let (name, bytes, _) = deliver(&mut s, &pending, None);
        assert!(name == file && !bytes.is_empty(), "{command}: {name}");
    }
}

/// A map's PDF, which Print Map downloads, is held to the room a download has.
#[test]
fn a_browsers_printed_map_is_held_to_its_room() {
    let files = Files::new();
    let mut s = session(&files, true);
    let params = json!({"path": "map.pdf"});
    s.download_cap = Some(100);
    let e = s.run("share.exportMap", &params).unwrap_err();
    assert!(e.contains(".pdf: stopped once the file passed"), "{e}");
    s.download_cap = None;
    let pending = s.run("share.exportMap", &params).unwrap();
    let (_, whole, _) = deliver(&mut s, &pending, None);
    s.download_cap = Some(whole.len() - 1);
    assert!(s.run("share.exportMap", &params).is_err());
    // By the file's own size, not the drawing's, which is compressed as it is written.
    s.download_cap = Some(whole.len());
    let pending = s.run("share.exportMap", &params).unwrap();
    assert_eq!(deliver(&mut s, &pending, None).1, whole);
    // Written, nothing holds it, and it is the same file.
    let mut s = session(&files, false);
    let path = files.path().join("written.pdf");
    s.run("share.exportMap", &json!({"path": path})).unwrap();
    assert_eq!(std::fs::read(path).unwrap(), whole);
}

/// A map that takes more memory to draw than the browser is planned for is refused before it is
/// drawn, less for a GeoTIFF, whose bands are held beside the picture.
#[test]
fn a_browsers_map_too_large_to_draw_is_refused() {
    let files = Files::new();
    let mut s = session(&files, true);
    let side = |pixels: u32, file: &str| json!({"width": pixels, "height": pixels, "dpi": 96, "path": file});
    for (pixels, file, takes) in [(4097, "map.tif", 257), (8000, "map.tif", 977)] {
        let e = s.run("share.exportMap", &side(pixels, file)).unwrap_err();
        assert!(e.contains(&format!("takes about {takes} MiB, more than the 256 MiB")), "{e}");
        assert!(e.contains("smaller width, height or dpi"), "{e}");
    }
    let map = |s: &Session, pixels, file| crate::cmd::share::map_work(s, &side(pixels, file)).map(drop);
    map(&s, 4096, "map.tif").unwrap();
    map(&s, 8000, "map.png").unwrap();
    map(&s, 8000, "map.pdf").unwrap();
    // A turned map is turned from a north-up picture of the box around it, held beside it.
    s.run("map.setBearing", &json!({"bearing": 45})).unwrap();
    let e = map(&s, 6000, "map.png").unwrap_err();
    assert!(e.contains("takes about 394 MiB, more than the 256 MiB the web app has"), "{e}");
    map(&s, 4000, "map.png").unwrap();
    // A tilted one, turned or not, isn't: it holds a band of its ground and a mask instead, on
    // terrain all the bands.
    s.run("map.setPitch", &json!({"pitch": 45})).unwrap();
    map(&s, 6000, "map.png").unwrap();
    let e = map(&s, 6000, "map.pdf").unwrap_err();
    assert!(e.contains("more than the 256 MiB the web app has"), "{e}");
    let e = map(&s, 8000, "map.png").unwrap_err();
    assert!(e.contains("more than the 256 MiB the web app has"), "{e}");
    // Near the horizon there are several bands.
    s.run("map.setPitch", &json!({"pitch": 75})).unwrap();
    let largest = |s: &Session| (6000..8000).step_by(100).take_while(|&side| map(s, side, "map.png").is_ok()).last();
    let flat = largest(&s);
    s.run("map.terrain", &json!({"tiles": "https://example.com/{z}/{x}/{y}.png"})).unwrap();
    assert!(largest(&s) < flat, "{:?} on terrain, {flat:?} without", largest(&s));
    s.run("map.terrain", &json!({"off": true})).unwrap();
    s.run("map.setPitch", &json!({"pitch": 0})).unwrap();
    // The globe turns as it draws.
    s.run("map.projection", &json!({"type": "globe"})).unwrap();
    map(&s, 8000, "map.png").unwrap();
    s.run("map.projection", &json!({"type": "mercator"})).unwrap();
    s.run("map.setBearing", &json!({"bearing": 0})).unwrap();
    // Written, or with no limit to the download (a phone), the browser's limit doesn't hold: how
    // much more there is depends on the computer, so this only looks at whose limit it is.
    s.offer_files(Some(crate::cmd::exports::NO_DOWNLOAD_LIMIT));
    for s in [&s, &session(&files, false)] {
        map(s, 4096, "map.tif").unwrap();
        if let Err(e) = map(s, 8000, "map.tif") {
            assert!(e.contains("RustGIS can plan for on this device now"), "{e}");
        }
    }
}

/// An STL's room is for the triangles it keeps: zero-area ones, which it leaves out, take none of
/// it. A point's cube of next to no height keeps its top and bottom, 284 bytes; a whole cube is
/// 684.
#[test]
fn a_browser_stl_is_held_to_its_room_by_the_triangles_it_keeps() {
    let files = Files::new();
    let mut s = session(&files, true);
    // Enough points that their mesh is past what any download's may hold, whatever its room.
    let mut many = Dataset::new("Many", GeometryType::Point, vec![]);
    for k in 0..30_000 {
        many.push(Some(Geometry::Point(rustgis_data::Coord::new(f64::from(k % 300) * 0.1, f64::from(k / 300) * 0.1))), vec![]);
    }
    s.map_mut().add_dataset(many);
    let flat = json!({"layer": "Places", "height": 1e-12, "path": "flat.stl"});
    let cube = json!({"layer": "Places", "path": "cube.stl"});
    let flat_many = json!({"layer": "Many", "height": 1e-12, "path": "many.stl"});
    for (params, bytes) in [(&flat, 284), (&cube, 684), (&flat_many, 84 + 30_000 * 200)] {
        s.download_cap = Some(bytes - 1);
        let e = s.run("share.export3d", params).unwrap_err();
        assert!(e.contains(".stl: stopped once the file passed"), "{e}");
        assert!(s.take_gp_files().is_empty());
        s.download_cap = Some(bytes);
        let pending = s.run("share.export3d", params).unwrap();
        let (_, file, answer) = deliver(&mut s, &pending, None);
        assert_eq!(file.len(), bytes);
        answer.unwrap();
    }
}

/// A full queue is refused before a file command makes anything: nothing of the file is said.
#[test]
fn a_browser_file_command_is_refused_before_it_is_made_when_no_more_can_wait() {
    let files = Files::new();
    let mut s = items(&files, true);
    for i in 0..crate::cmd::exports::MAX_DOWNLOADS {
        s.run("style.save", &json!({"path": format!("{i}.rgisstyle")})).unwrap();
    }
    let mark = s.notice_mark();
    let e = s.run("project.saveTemplate", &json!({"path": "t.rgistemplate"})).unwrap_err();
    assert!(e.contains("file export queue limit reached"), "{e}");
    assert_eq!(said(&s, mark), [e]);
    assert_eq!(s.take_gp_files().len(), crate::cmd::exports::MAX_DOWNLOADS);
}

/// The session log downloads as CSV or JSON Lines, in the format its name or `format` says.
#[test]
fn a_browser_session_log_downloads_in_its_format() {
    let files = Files::new();
    let mut s = session(&files, true);
    for (params, file, first) in
        [(json!({"path": "out/log.csv"}), "log.csv", "time_utc,"), (json!({"path": "log", "format": "jsonl"}), "log", "{")]
    {
        let mark = s.notice_mark();
        let pending = s.run("project.exportLog", &params).unwrap();
        assert_eq!(said(&s, mark), Vec::<String>::new());
        let (name, bytes, answer) = deliver(&mut s, &pending, None);
        assert_eq!(name, file);
        assert!(bytes.starts_with(first.as_bytes()), "{file}: {}", String::from_utf8_lossy(&bytes));
        let entries = answer.unwrap()["entries"].clone();
        let notices = said(&s, mark);
        let out = format!("Exported the session log ({entries} entries) to {file}");
        assert!(notices.contains(&out), "{notices:?}");
        assert_eq!(notices.iter().any(|n| n.contains("the folder in")), params["path"] == "out/log.csv", "{notices:?}");
    }
    let e = s.run("project.exportLog", &json!({"path": "log.rgis"})).unwrap_err();
    assert!(e.contains("not a .rgis one"), "{e}");
    assert!(s.take_gp_files().is_empty());
}

/// Save and Save As download the project. It stays unsaved and has no file; Save As names it
/// after the download once the download is taken.
#[test]
fn a_browser_project_save_downloads_the_project() {
    let files = Files::new();
    for (command, path, file, named) in [
        ("project.saveAs", "Atlas.rgis", "Atlas.rgis", "Atlas"),
        ("project.saveAs", "/home/me/Atlas", "Atlas.rgis", "Atlas"),
        ("project.save", "Copy.rgis", "Copy.rgis", "Untitled"),
    ] {
        let mut s = session(&files, true);
        s.project.name = "Untitled".into();
        s.mark_saved();
        let (mark, steps) = (s.notice_mark(), s.undo_depth());
        let pending = s.run(command, &json!({"path": path})).unwrap();
        assert_eq!((s.project.name.as_str(), said(&s, mark)), ("Untitled", Vec::new()), "{command}");
        let (name, bytes, answer) = deliver(&mut s, &pending, None);
        assert_eq!(name, file);
        let saved = Project::from_json(std::str::from_utf8(&bytes).unwrap()).unwrap();
        assert_eq!(saved.name, named, "{command}");
        assert_eq!(s.project.name, named, "{command}");
        assert_eq!(answer.unwrap()["path"], file);
        let notices = said(&s, mark);
        let offered = format!("Download offered: {file}. The browser doesn't say whether it saved the file.");
        assert!(notices.contains(&offered), "{notices:?}");
        assert!(!notices.iter().any(|n| n.starts_with("Saved ") || n.contains("first 200")), "{notices:?}");
        // A rename leaves it unsaved; a download under its own name changes nothing.
        assert_eq!(s.dirty(), named != "Untitled", "{command}");
        assert_eq!((s.path.is_none(), s.undo_depth()), (true, steps), "{command}");
    }
    // Not taken, or renamed meanwhile: the name stays.
    let mut s = session(&files, true);
    s.project.name = "Untitled".into();
    let pending = s.run("project.saveAs", &json!({"path": "Atlas.rgis"})).unwrap();
    let mark = s.notice_mark();
    deliver(&mut s, &pending, Some("download blocked")).2.unwrap();
    assert_eq!((s.project.name.as_str(), said(&s, mark)), ("Untitled", vec!["download blocked".to_string()]));
    let pending = s.run("project.saveAs", &json!({"path": "Atlas.rgis"})).unwrap();
    s.run("project.rename", &json!({"name": "Later"})).unwrap();
    deliver(&mut s, &pending, None).2.unwrap();
    assert_eq!(s.project.name, "Later");
    // A name longer than a project's is cut, and that is said.
    let long = "n".repeat(201);
    let pending = s.run("project.saveAs", &json!({"path": format!("{long}.rgis")})).unwrap();
    let mark = s.notice_mark();
    deliver(&mut s, &pending, None).2.unwrap();
    assert_eq!(s.project.name, "n".repeat(200));
    assert!(said(&s, mark).iter().any(|n| n.contains("201 characters") && n.contains("first 200")));
    // Refused as the desktop refuses it.
    let e = s.run("project.saveAs", &json!({"path": "atlas.geojson"})).unwrap_err();
    assert!(e.contains("not a .geojson one"), "{e}");
    assert!(s.take_gp_files().is_empty());
}

/// A file command that fails, and a download not taken, say only why.
#[test]
fn a_browser_file_not_made_or_not_taken_says_only_why() {
    let files = Files::new();
    let mut s = items(&files, true);
    let e = s.run("map.save", &json!({"path": "m.rgismap", "map": "nowhere"})).unwrap_err();
    assert!(e.contains("nowhere"), "{e}");
    assert!(s.take_gp_files().is_empty());
    let pending = s.run("project.saveTemplate", &json!({"path": "t.rgistemplate"})).unwrap();
    let mark = s.notice_mark();
    let (_, _, answer) = deliver(&mut s, &pending, Some("download blocked"));
    assert_eq!(answer.unwrap()["delivered"], false);
    assert_eq!(said(&s, mark), ["download blocked"]);
    // Dropped with a script that fails afterwards, and said.
    let mark = s.notice_mark();
    let script = "map.save {\"path\": \"m.rgismap\"}\nno.suchCommand";
    s.run("script.run", &json!({"script": script})).unwrap_err();
    let notices = said(&s, mark);
    assert!(notices.iter().any(|n| n == "1 file(s) not downloaded, as the command that made them failed: m.rgismap"), "{notices:?}");
    assert!(s.take_gp_files().is_empty());
}

/// A model exported from a graph that couldn't be read whole says so once its download is
/// taken, and a whole graph's export doesn't.
#[test]
fn a_browser_model_export_says_what_its_graph_left_out() {
    let files = Files::new();
    let mut s = session(&files, true);
    for (nodes, left_out) in [(json!([]), false), (json!(["not a node"]), true)] {
        let mark = s.notice_mark();
        let params = json!({"graph": {"nodes": nodes, "edges": []}, "path": "m.model.json"});
        let pending = s.run("model.export", &params).unwrap();
        assert_eq!(said(&s, mark), Vec::<String>::new());
        assert_eq!(pending["messages"].to_string().contains("1 node(s) left out"), left_out, "{pending}");
        deliver(&mut s, &pending, None).2.unwrap();
        let notices = said(&s, mark);
        assert_eq!(notices.iter().filter(|n| n.contains("1 node(s) left out")).count(), usize::from(left_out), "{notices:?}");
    }
}

/// What needs a file to stay where it is, or a folder, is refused with what to do instead, before
/// anything is made.
#[test]
fn what_a_download_cant_stand_in_for_is_refused() {
    let files = Files::new();
    let mut s = items(&files, true);
    // A shared item a project opened in the browser lists.
    for (id, kind) in ["webMap", "webLayer", "webScene", "linkChart"].into_iter().enumerate() {
        s.project.shared.push(crate::cmd::sharing::SharedItem {
            id: id as u32 + 1,
            kind: kind.into(),
            name: "Old".into(),
            source: "Places".into(),
            path: "/srv/old".into(),
            created: 0.0,
            updated: 0.0,
            bytes: 1,
            this_session: false,
            remote: None,
        });
    }
    let (layers, layouts, shared) = (s.map().layers.len(), s.project.layouts.len(), s.project.shared.clone());
    let path = |command: &str| format!("the web app can't update a shared file in place; run {command} with a path");
    for (command, params, why) in [
        ("share.saveWebMap", json!({}), path("share.webMap")),
        ("share.replaceWebLayer", json!({}), path("share.webLayer")),
        ("share.saveWebScene", json!({}), path("share.webScene")),
        ("share.saveWebLinkChart", json!({}), path("share.linkChart")),
        ("share.webMap", json!({}), "pass a path".into()),
        ("share.webStyle", json!({"layer": "Places"}), "pass a path".into()),
        ("share.dataStore", json!({"path": "/srv/shares"}), "can't write to a folder".into()),
        ("share.upload", json!({"path": "a.csv"}), "desktop app".into()),
        ("animation.export", json!({"path": "a.zip"}), "exporting animations needs the desktop app".into()),
        ("raster.project", json!({"layer": "Dem", "crs": "EPSG:3857", "path": "p.tif"}), "leave out path".into()),
        ("raster.rasterize", json!({"layer": "training", "cellSize": 0.01, "path": "r.tif"}), "leave out path".into()),
        ("raster.mosaic", json!({"inputs": ["Dem", "Dem"], "path": "m.tif"}), "leave out path".into()),
        (
            "raster.georeference",
            json!({"layer": "Dem", "transform": "similarity", "points": [[0, 0, 0, 1], [1, 1, 1, 0]], "path": "g.tif"}),
            "leave out path".into(),
        ),
        ("layout.publication", json!({"coverage": "c.png"}), "leave out coverage".into()),
    ] {
        let e = s.run(command, &params).unwrap_err();
        assert!(e.contains(&why), "{command}: {e}");
        assert!(s.take_gp_files().is_empty(), "{command}");
    }
    assert_eq!((s.map().layers.len(), s.project.layouts.len()), (layers, layouts));
    assert_eq!(s.project.shared, shared);
    // What the refusals leave to do still works: a result kept in the project, a store removed.
    s.run("raster.mosaic", &json!({"inputs": ["Dem", "Dem"]})).unwrap();
    s.run("share.dataStore", &json!({})).unwrap();
}

/// [`session`] with a few points a vector tile archive can hold.
fn spots(files: &Files, browser: bool) -> Session {
    let mut s = session(files, browser);
    let mut ds = Dataset::new("Spots", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    for i in 0..40 {
        let at = rustgis_data::Coord::new(f64::from(i) * 4.0 - 80.0, f64::from(i) - 20.0);
        ds.push(Some(Geometry::Point(at)), vec![Cell::Text(format!("spot {i}"))]);
    }
    s.map_mut().add_dataset(ds);
    s
}

/// A tool's file where files are downloaded has the room the downloads waiting leave: one that
/// fits it to the byte is the desktop's file, with what the desktop says of it; with a byte less
/// it is refused as it is made, nothing waits, and the history keeps the failed run.
#[test]
fn a_browser_tool_file_is_held_to_its_room_as_it_is_made() {
    for (tool, input, file, webp) in [
        ("vectorToPmtiles", "Spots", "spots.pmtiles", false),
        ("rasterToPmtiles", "Dem", "dem.pmtiles", false),
        ("rasterToPmtiles", "Dem", "webp.pmtiles", true),
    ] {
        let files = Files::new();
        let params = |output: &str| {
            let mut p = json!({"input": input, "minZoom": 0, "maxZoom": 3, "output": output});
            if webp {
                p["format"] = json!("WebP");
            }
            json!({"tool": tool, "params": p})
        };
        let mut desktop = spots(&files, false);
        let path = files.path().join(file);
        desktop.run("gp.run", &params(path.to_str().unwrap())).unwrap();
        let written = std::fs::read(&path).unwrap();
        let desktop_said = desktop.project.gp_history.last().unwrap().messages.clone();

        let mut s = spots(&files, true);
        s.download_cap = Some(written.len());
        let pending = s.run("gp.run", &params(file)).unwrap_or_else(|e| panic!("{tool}: {e}"));
        let (_, bytes, answer) = deliver(&mut s, &pending, None);
        assert!(bytes == written, "{tool}: {} bytes downloaded, {} written", bytes.len(), written.len());
        assert_eq!(answer.unwrap()["messages"], json!(desktop_said), "{tool}");

        s.download_cap = Some(written.len() - 1);
        let e = s.run("gp.run", &params(file)).unwrap_err();
        assert!(e.contains(&format!("{file}: stopped once the file passed")) && e.contains("make a smaller file"), "{tool}: {e}");
        assert!(s.take_gp_files().is_empty(), "{tool}");
        let record = s.project.gp_history.last().unwrap();
        assert!(!record.ok && record.messages == [e.clone()], "{tool}: {:?}", record.messages);
    }
}

/// A script, a model and a task step run a tool's file under the same room.
#[test]
fn a_browser_tool_file_from_a_script_model_or_task_is_held_to_its_room() {
    let tool = json!({"tool": "vectorToPmtiles", "params": {"input": "Spots", "minZoom": 0, "maxZoom": 0}});
    let files = Files::new();
    let mut s = spots(&files, true);
    s.run("model.new", &json!({"name": "File", "steps": [tool]})).unwrap();
    s.run("task.new", &json!({"name": "File", "steps": [{"title": "Export", "command": "gp.run", "params": tool}]})).unwrap();
    s.download_cap = Some(100);
    for (command, params) in [
        ("script.run", json!({"script": format!("gp.run {tool}")})),
        ("model.run", json!({"name": "File"})),
        ("task.run", json!({"task": "File"})),
    ] {
        let e = s.run(command, &params).unwrap_err();
        assert!(e.contains(".pmtiles: stopped once the file passed"), "{command}: {e}");
        assert!(s.take_gp_files().is_empty(), "{command}");
    }
}

/// Runs the raster tile tool over Dem, counting how often the run looks at Cancel, once or more
/// a tile, and takes what it queued.
fn tiles_counted(s: &mut Session) -> (CmdResult, u64) {
    let control = rustgis_analysis::control::Control::cancelled_at_look(u64::MAX);
    let params = json!({"input": "Dem", "minZoom": 0, "maxZoom": 11});
    let made = crate::cmd::gp::run_tool_with(s, "rasterToPmtiles", &params, &control);
    s.take_gp_files();
    (made, control.looked())
}

/// A tool that makes a file draws no tile after the one that takes the file past its room.
#[test]
fn a_browser_tool_file_past_its_room_draws_no_more_tiles() {
    let files = Files::new();
    let mut s = session(&files, true);
    let (made, whole) = tiles_counted(&mut s);
    made.unwrap();
    assert!(whole > 100, "{whole} looks for the whole archive");
    // Room for the header, not for a tile.
    s.download_cap = Some(200);
    let (made, looked) = tiles_counted(&mut s);
    assert!(looked * 10 < whole, "{looked} looks past the room, {whole} for the whole archive: {made:?}");
    let e = made.unwrap_err();
    assert!(e.contains("stopped once the file passed"), "{e}");
}

/// A tool that makes a file is refused before it draws a tile when no more downloads can wait.
#[test]
fn a_browser_tool_file_is_refused_before_it_is_made_when_no_more_can_wait() {
    let files = Files::new();
    let mut s = session(&files, true);
    for i in 0..crate::cmd::exports::MAX_DOWNLOADS {
        s.run("share.exportTable", &json!({"table": "Totals", "path": format!("{i}.csv")})).unwrap();
    }
    let (made, looked) = tiles_counted(&mut s);
    // The one look before a run starts.
    assert!(looked <= 1, "{looked} looks with the queue full: {made:?}");
    let e = made.unwrap_err();
    assert!(e.contains("file export queue limit reached"), "{e}");
    assert!(!s.project.gp_history.last().unwrap().ok);
}

/// [`session`] with the layer "Held" in UTM 31N: points, one of them a place that can't be given
/// in longitude/latitude, with text that exports have something to say of.
fn held_in_utm(files: &Files, browser: bool, rows: u32) -> Session {
    let mut s = session(files, browser);
    let mut ds = Dataset::new("Held", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    for i in 0..rows {
        ds.push(Some(Geometry::Point(rustgis_data::Coord::new(2.0 + f64::from(i % 100) * 0.01, 48.0))), vec![Cell::Text(format!(" ={i}"))]);
    }
    ds.hold_in(rustgis_data::raster::Crs::from_epsg(32631).unwrap()).unwrap();
    ds.push(Some(Geometry::Point(rustgis_data::Coord::new(1e9, 5_411_500.0))), vec![Cell::Text("far east".into())]);
    s.map_mut().add_dataset(ds);
    s
}

/// A layer held in another system downloads the file the desktop writes, with what the desktop
/// says of it, however it is converted on the way.
#[test]
fn a_browser_download_of_a_projected_layer_is_the_desktops_file() {
    let cases = [
        ("share.exportLayer", json!({"layer": "Held"}), "h.geojson", true),
        ("share.exportLayer", json!({"layer": "Held"}), "h.csv", true),
        ("share.exportLayer", json!({"layer": "Held"}), "h.kml", true),
        ("share.exportLayer", json!({"layer": "Held"}), "h.kmz", true),
        ("share.exportLayer", json!({"layer": "Held"}), "h.gpx", true),
        ("share.exportLayer", json!({"layer": "Held", "crs": "EPSG:32632"}), "h.csv", true),
        ("data.convert", json!({"layer": "Held", "format": "geojson"}), "c.geojson", true),
        ("data.convert", json!({"layer": "Held", "format": "csv"}), "c.csv", true),
        ("data.convert", json!({"layer": "Held", "format": "kml"}), "c.kml", true),
        ("data.convert", json!({"layer": "Held", "format": "gpx"}), "c.gpx", true),
        ("data.convert", json!({"layer": "Held", "format": "wkt"}), "c.txt", true),
        ("share.webLayer", json!({"layer": "Held"}), "web.zip", false),
        ("share.geodataService", json!({}), "service.zip", false),
    ];
    for (command, params, file, same_bytes) in cases {
        let files = Files::new();
        let mut desktop = held_in_utm(&files, false, 20);
        let path = files.path().join(file);
        let path = path.to_str().unwrap();
        let mark = desktop.notice_mark();
        desktop.run(command, &to(&params, path)).unwrap_or_else(|e| panic!("{command} {file}: {e}"));
        let written = std::fs::read(path).unwrap();
        let folder = format!("{}{}", files.path().display(), std::path::MAIN_SEPARATOR);
        let mut desktop_said: Vec<String> =
            said(&desktop, mark).into_iter().map(|n| n.replace(&folder, "")).filter(|n| !says_it_is_out(n)).collect();
        desktop_said.sort();
        assert!(desktop_said.iter().any(|n| n.contains("can't be given in")), "{command} {file}: {desktop_said:?}");
        let mut browser = held_in_utm(&files, true, 20);
        let mark = browser.notice_mark();
        let pending = browser.run(command, &to(&params, file)).unwrap_or_else(|e| panic!("{command} {file}: {e}"));
        let (_, bytes, answer) = deliver(&mut browser, &pending, None);
        answer.unwrap();
        if same_bytes {
            assert!(bytes == written, "{command} {file}: {} bytes downloaded, {} written", bytes.len(), written.len());
        } else {
            assert_same_shape(&bytes, &written, &format!("{command} {file}"));
        }
        let mut rest: Vec<_> = said(&browser, mark).into_iter().filter(|n| !says_it_is_out(n)).collect();
        rest.sort();
        assert_eq!(rest, desktop_said, "{command} {file}");
    }
}

/// A download that needs a converted copy of a layer whole (a Shapefile in another system, a
/// mobile package's simplified layers) is refused before the copy is made when the layer's
/// features are more than the download has room for, saying what to do.
#[test]
fn a_browser_download_needing_a_converted_copy_past_its_room_is_refused() {
    let files = Files::new();
    let mut s = held_in_utm(&files, true, 20_000);
    s.download_cap = Some(1 << 20);
    for (command, params, file) in [
        ("share.exportLayer", json!({"layer": "Held", "crs": "EPSG:32632"}), "h.zip"),
        ("share.exportLayer", json!({"layer": "Held", "crs": "EPSG:4326"}), "h.parquet"),
        ("map.package", json!({"mobile": true}), "m.rgismpk"),
    ] {
        let e = s.run(command, &to(&params, file)).unwrap_err();
        assert!(e.contains("Held") && e.contains("copy of") && e.contains("more than the 1 MiB"), "{command} {file}: {e}");
        assert!(e.contains("Make Layer From Selected Features") && e.contains("desktop app"), "{command} {file}: {e}");
        assert!(s.take_gp_files().is_empty(), "{command} {file}");
    }
}
