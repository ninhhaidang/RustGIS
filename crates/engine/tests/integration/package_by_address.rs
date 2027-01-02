//! An ArcGIS package added by its address (#5086). What needs the crate's own functions is in
//! `src/tests/esri_packages.rs`.

use rustgis_engine::{Project, Session};
use serde_json::json;

use crate::common::new_session;

/// A folder of a test's own, removed after it.
struct Dir(std::path::PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir(name: &str) -> Dir {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-{name}-{}-{nanos}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    dir
}

const PKINFO: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<pkinfo><name>Chile</name><version>3.1</version><type>Project Package</type></pkinfo>"#;

fn point(name: &str, x: f64, y: f64) -> String {
    format!(
        r#"{{"type":"FeatureCollection","features":[{{"type":"Feature","properties":{{"name":"{name}"}},"geometry":{{"type":"Point","coordinates":[{x},{y}]}}}}]}}"#
    )
}

const GPX: &str = r#"<?xml version="1.0"?><gpx version="1.1" creator="t" xmlns="http://www.topografix.com/GPX/1/1">
<wpt lat="-33.4" lon="-70.6"><name>Santiago</name></wpt>
<trk><name>Ride</name><trkseg><trkpt lat="-33.4" lon="-70.6"/><trkpt lat="-33.5" lon="-70.7"/></trkseg></trk></gpx>"#;

/// A 7z archive of `files`, as ArcGIS writes a package (LZMA, not solid).
fn package(files: &[(&str, &str)]) -> Vec<u8> {
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod};
    let mut w = ArchiveWriter::new(std::io::Cursor::new(Vec::new())).unwrap();
    w.set_content_methods(vec![EncoderMethod::LZMA.into()]);
    for (name, text) in files {
        w.push_archive_entry(ArchiveEntry::new_file(name), Some(std::io::Cursor::new(text.as_bytes().to_vec()))).unwrap();
    }
    w.finish().unwrap().into_inner()
}

/// The sample package: its description, an old and a new version folder, common data, and what
/// isn't data (a project, a map, a toolbox, a style).
fn chile() -> Vec<u8> {
    let (santiago, valpo, old) = (point("Santiago", -70.6, -33.4), point("Valparaiso", -71.6, -33.0), point("Old", 0.0, 0.0));
    package(&[
        ("esriinfo/item.pkinfo", PKINFO),
        ("commondata/userdata/capital.geojson", &santiago),
        ("p20/chile/towns.geojson", &old),
        ("p20/chile.aprx", "old project"),
        ("p30/chile/towns.geojson", &valpo),
        ("p30/chile/trip.gpx", GPX),
        ("p30/chile.aprx", "project"),
        ("p30/chile.mapx", "map"),
        ("p30/tools.atbx", "toolbox"),
        ("p30/house.stylx", "style"),
    ])
}

/// A session that unpacks packages to `dir`'s `Packages` folder.
fn session(dir: &Dir) -> Session {
    let mut s = new_session(Project::default());
    s.set_packages_folder(Some(dir.0.join("Packages")));
    s
}

fn names(s: &Session) -> Vec<String> {
    let mut names: Vec<String> = s.map().layers.iter().map(|l| l.name.clone()).collect();
    names.sort();
    names
}

/// Serves each file by its exact path and query (others are 404) on a local port, keeping the
/// paths asked for; returns the base address and them.
fn serve_files(files: Vec<(String, Vec<u8>)>) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = asked.clone();
    let serving = std::thread::Builder::new().spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let mut buf = [0u8; 4096];
            let read = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..read]);
            let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
            log.lock().unwrap().push(path.clone());
            match files.iter().find(|(p, _)| *p == path) {
                Some((_, body)) => {
                    let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = s.write_all(body);
                }
                None => {
                    let _ = write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                }
            }
        }
    });
    serving.unwrap();
    (base, asked)
}

/// A package by its address (#5086): downloaded, unpacked to the packages folder under the
/// address's file name (its query left out) and its data added, as one on this computer is. The
/// same package again, from a file too, reuses the folder.
#[test]
fn a_package_by_address_is_unpacked_and_its_data_added() {
    let dir = dir("package-url");
    let (base, asked) = serve_files(vec![
        ("/d/Chile.ppkx?token=1".into(), chile()),
        ("/d/page.ppkx".into(), b"<!DOCTYPE html><html>".to_vec()),
        ("/d/a.geojson".into(), point("A", 1.0, 2.0).into_bytes()),
    ]);
    let url = format!("{base}/d/Chile.ppkx?token=1");
    let mut s = session(&dir);
    let camera = s.map().camera;
    let result = s.run("layer.addUrl", &json!({"url": url, "layer": "p30/chile/towns.geojson", "name": "Ports", "zoom": false})).unwrap();
    assert_eq!(names(&s), ["Ports"]);
    assert_eq!(s.map().camera, camera, "the view is kept");
    let folder = dir.0.join("Packages").join("Chile");
    assert_eq!(result["package"]["folder"], json!(folder.display().to_string()));
    assert_eq!(result["package"]["reused"], false);
    // The layer's data is the folder's, whatever becomes of the address.
    let saved = serde_json::to_string(&s.project).unwrap();
    assert!(!saved.contains("token=1") && !saved.contains(&base), "{saved}");
    let result = s.run("layer.addUrl", &json!({"url": url})).unwrap();
    assert_eq!(result["package"]["reused"], true);
    assert_eq!(names(&s).len(), 6);
    // Several by name: those alone.
    let mut some = session(&dir);
    let picked = json!(["p30/chile/towns.geojson", "commondata/userdata/capital.geojson"]);
    some.run("layer.addUrl", &json!({"url": url, "layers": picked})).unwrap();
    assert_eq!(names(&some).len(), 2, "{:?}", names(&some));
    let path = dir.0.join("Chile.ppkx");
    std::fs::write(&path, chile()).unwrap();
    let result = s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    assert_eq!(result["package"]["reused"], true);
    // Another file has no datasets to name: said, and the file added.
    let mark = some.notice_mark();
    some.run("layer.addUrl", &json!({"url": format!("{base}/d/a.geojson"), "layers": picked})).unwrap();
    assert!(some.notices_since(mark).iter().any(|n| n.text.starts_with("\"layers\" was ignored")));
    // A page in its place is said to be one.
    let error = s.run("layer.addUrl", &json!({"url": format!("{base}/d/page.ppkx")})).unwrap_err();
    assert!(error.contains("a web page answered, not a data file"), "{error}");
    // What a package doesn't take is refused before anything is fetched.
    let before = asked.lock().unwrap().len();
    for (key, value) in [
        ("bbox", json!([0, 0, 1, 1])),
        ("as", json!("scan")),
        ("bytes", json!([0, 9])),
        ("where", json!("a > 1")),
        ("service", json!(true)),
        ("dates", json!(["2026-01-01"])),
        ("start", json!("2026-01-01")),
        ("cog", json!(true)),
        ("format", json!("grib")),
        ("ctl", json!("DSET ^a.bin")),
        ("coverageCrs", json!("EPSG:4326")),
        ("bounds", json!([0, 0, 1, 1])),
        ("drawingInfo", json!({"renderer": {}})),
        ("undef", json!("keep")),
        ("variable", json!("t")),
        ("index", json!({"time": 1})),
    ] {
        let error = s.run("layer.addUrl", &json!({"url": url, key: value})).unwrap_err();
        assert!(error.contains(&format!("leave out \"{key}\"")) && !error.contains("token=1"), "{error}");
    }
    // (`"whole"` asks for what a package always is, and `"fromDocument"` only says where its address came from.)
    // Nor for a GeoLibre project's layer, or by a command that says it reaches the network alone.
    let error = rustgis_engine::cmd::layer::package_options(&json!({"geolibreLayer": 7}), "Chile.ppkx").unwrap_err();
    assert!(error.contains("isn't read as a GeoLibre project's layer"), "{error}");
    let error = s.run("portal.add", &json!({"url": url})).unwrap_err();
    assert!(error.contains("add it by its address with Add Data From URL") && !error.contains("token=1"), "{error}");
    let code = rustgis_data::error::ErrorCode::from_message(&error);
    assert_eq!(code, Some(rustgis_data::error::ErrorCode::UnsupportedPackage), "{error}");
    assert_eq!(asked.lock().unwrap().len(), before);
}

/// The name an address gives a package is a file's: its escapes read, and nothing in it another
/// folder.
#[test]
fn a_package_s_name_is_read_from_its_address() {
    use rustgis_engine::cmd::layer::package_name;
    for (url, name) in [
        ("https://e.org/My%20Map.ppkx?x=1#a", Some("My Map.ppkx")),
        ("https://e.org/d/%C3%81guas.LPKX", Some("Águas.LPKX")),
        ("https://e.org/a%2F..%5Cb%3A%3F.mpk", Some("a_.._b__.mpk")),
        ("https://e.org/x.ppkx/data", None),
        ("https://e.org/data?f=x.ppkx", None),
    ] {
        assert_eq!(package_name(url).as_deref(), name, "{url}");
    }
    // As long as a file's can be, so the folder is the one the file itself unpacks to.
    let long = format!("{}.ppkx", "x".repeat(130));
    assert_eq!(package_name(&format!("https://e.org/{long}")), Some(long));
    let cut = package_name(&format!("https://e.org/{}.ppkx", "x".repeat(4000))).unwrap();
    assert!(cut.chars().count() == 255 && cut.ends_with("x.ppkx"), "{cut}");
}
