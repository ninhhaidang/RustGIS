//! ArcGIS Pro and ArcMap packages (#4159): added by path or by address, and refused by name with how
//! to get at their data where they aren't opened (Add Data by its bytes, and Open Project).
use super::*;
use rustgis_data::loss::LossCode;

/// Each package's extension and the words its refusal names it with.
const PACKAGES: &[(&str, &str)] = &[
    ("ppkx", "an ArcGIS Pro project package (a 7z archive)"),
    ("mpkx", "an ArcGIS Pro map package (a 7z archive)"),
    ("lpkx", "an ArcGIS Pro layer package (a 7z archive)"),
    ("mpk", "an ArcMap map package (an archive that 7-Zip opens)"),
    ("lpk", "an ArcMap layer package (an archive that 7-Zip opens)"),
];

/// The start of a 7z archive, as an ArcGIS Pro package begins.
const SEVEN_ZIP: &[u8] = b"7z\xBC\xAF\x27\x1C\x00\x04";

const HOW: &str = ": unpack it, with 7-Zip for one, and add the data inside, such as its .gdb folder";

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
    let mut s = Session::new(Project::default());
    s.set_packages_folder(Some(dir.0.join("Packages")));
    s
}

fn names(s: &Session) -> Vec<String> {
    let mut names: Vec<String> = s.map().layers.iter().map(|l| l.name.clone()).collect();
    names.sort();
    names
}

#[test]
fn a_package_s_data_is_added_from_its_newest_version_and_what_isn_t_data_is_said() {
    let dir = dir("package-add");
    let path = dir.0.join("Chile.ppkx");
    std::fs::write(&path, chile()).unwrap();
    let mut s = session(&dir);
    let mark = s.notice_mark();
    let result = s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    // The common data and p30's: its towns (not p20's), and the GPX's layers.
    let added = names(&s);
    assert_eq!(added.len(), 5, "the GPX's waypoints, tracks and track points too: {added:?}");
    assert!(added.contains(&"capital".to_string()) && added.contains(&"towns".to_string()), "{added:?}");
    let towns = s.map().layers.iter().find(|l| l.name == "towns").unwrap();
    assert_eq!(towns.dataset.features.len(), 1);
    assert_eq!(result["package"]["version"], "p30");
    assert_eq!(result["package"]["name"], "Chile");
    assert_eq!(result["package"]["reused"], false);
    assert!(result["package"]["folder"].as_str().unwrap().ends_with("Chile"));
    let notices = s.notices_since(mark);
    let said = |words: &str| notices.iter().find(|n| n.text.contains(words));
    assert_eq!(said("newest version folder, p30; p20 left out").and_then(|n| n.loss()), Some(LossCode::DroppedPackageData), "{notices:?}");
    assert_eq!(said("project, map or layer files").and_then(|n| n.loss()), Some(LossCode::DroppedPackageDocument));
    assert!(said("2 ArcGIS project").is_some(), "the project and the map, not p20's: {notices:?}");
    // Its toolbox and style in one notice, each with its count.
    assert_eq!(said("1 toolbox and 1 style left out").and_then(|n| n.loss()), Some(LossCode::DroppedPackageItem));
    assert_eq!(notices.iter().filter(|n| n.loss() == Some(LossCode::DroppedPackageItem)).count(), 1, "{notices:?}");

    // Undone together; a second open reuses the folder the first unpacked.
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.map().layers.is_empty());
    let again = s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    assert_eq!(again["package"]["reused"], true);

    // Its data removed from the folder since: said, with how to unpack it again.
    let folder = std::path::PathBuf::from(again["package"]["folder"].as_str().unwrap());
    for gone in ["commondata", "p20", "p30"] {
        std::fs::remove_dir_all(folder.join(gone)).unwrap();
    }
    let error = s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap_err();
    assert!(error.contains("if its data was removed from there, remove that folder to unpack the package again"), "{error}");
    std::fs::remove_dir_all(&folder).unwrap();
    assert_eq!(s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap()["package"]["reused"], false);
}

#[test]
fn a_package_of_data_alone_says_nothing_was_left_out() {
    let dir = dir("package-clean");
    let path = dir.0.join("Towns.lpkx");
    std::fs::write(
        &path,
        package(&[
            ("esriinfo/item.pkinfo", &PKINFO.replace("Project Package", "Layer Package")),
            ("p30/towns.geojson", &point("A", 1.0, 2.0)),
        ]),
    )
    .unwrap();
    let mut s = session(&dir);
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    assert_eq!(names(&s), ["towns"]);
    assert!(s.notices_since(mark).iter().all(|n| n.loss().is_none()), "{:?}", s.notices_since(mark));
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("left out")));
}

/// A GrADS `"undef"` given with a package is said ignored once, of the package, and not again of
/// each dataset it adds (#3888).
#[test]
fn undef_given_with_a_package_is_said_ignored_once() {
    let dir = dir("package-undef");
    let path = dir.0.join("Towns.lpkx");
    let files = [
        ("esriinfo/item.pkinfo", PKINFO.replace("Project Package", "Layer Package")),
        ("p30/towns.geojson", point("A", 1.0, 2.0)),
        ("p30/roads.geojson", point("B", 3.0, 4.0)),
    ];
    std::fs::write(&path, package(&files.iter().map(|(n, t)| (*n, t.as_str())).collect::<Vec<_>>())).unwrap();
    let mut s = session(&dir);
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path.display().to_string(), "undef": false})).unwrap();
    let ignored = "the \"undef\" given is ignored: only a GrADS descriptor (.ctl) has an UNDEF value";
    let notices = s.notices_since(mark);
    assert_eq!(notices.iter().filter(|n| n.text == ignored).count(), 1, "{notices:?}");
    assert_eq!(names(&s).len(), 2, "{:?}", names(&s));
}

#[test]
fn a_package_is_listed_by_its_datasets_and_layers_and_one_is_added_by_its_name() {
    let dir = dir("package-list");
    let path = dir.0.join("Chile.ppkx");
    std::fs::write(&path, chile()).unwrap();
    let mut s = session(&dir);
    let listed = s.run("info.fileLayers", &json!({"path": path.display().to_string(), "link": true})).unwrap();
    let layers: Vec<&str> = listed["layers"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(layers.contains(&"commondata/userdata/capital.geojson"), "{layers:?}");
    assert!(layers.contains(&"p30/chile/towns.geojson"), "{layers:?}");
    assert_eq!(layers.iter().filter(|l| l.starts_with("p30/chile/trip.gpx/")).count(), 3, "{layers:?}");
    assert!(!layers.iter().any(|l| l.starts_with("p20")), "{layers:?}");
    assert_eq!(listed["count"], layers.len());
    // Nothing added by the listing.
    assert!(s.map().layers.is_empty());

    let track = layers.iter().find(|l| l.starts_with("p30/chile/trip.gpx/") && l.ends_with("tracks")).unwrap();
    s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": track})).unwrap();
    assert_eq!(s.map().layers.len(), 1, "{:?}", names(&s));
    s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": "P30/Chile/Towns.geojson"})).unwrap();
    // A layer of a dataset, its path in other case and its own name as the dataset lists it.
    let waypoints = layers.iter().find(|l| l.ends_with("waypoints")).unwrap().replacen("p30/chile/trip.gpx", "P30/CHILE/Trip.GPX", 1);
    s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": waypoints})).unwrap();
    assert_eq!(s.map().layers.len(), 3, "{:?}", names(&s));
    let missing = s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": "p30/nothing.shp"})).unwrap_err();
    assert!(
        missing.contains("Chile.ppkx: no layer 'p30/nothing.shp' in the package (it holds: commondata/userdata/capital.geojson"),
        "{missing}"
    );
    // A dataset of one layer holds no other: what follows its name names nothing.
    let beyond = s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": "p30/chile/towns.geojson/nothing"}));
    assert!(beyond.unwrap_err().contains("no layer 'p30/chile/towns.geojson/nothing' in the package (it holds:"));
    assert_eq!(s.map().layers.len(), 3);
}

#[test]
fn a_package_s_contents_are_said_again_after_a_command_that_said_them_is_rolled_back() {
    let dir = dir("package-rollback");
    let path = dir.0.join("Chile.ppkx");
    std::fs::write(&path, chile()).unwrap();
    let mut s = session(&dir);
    let add = format!("layer.addData {}", json!({"path": path.display().to_string()}));
    let mark = s.notice_mark();
    assert!(s.run("script.run", &json!({"script": format!("{add}\nmissing.command {{}}")})).is_err());
    assert!(s.map().layers.is_empty());
    assert!(!s.notices_since(mark).iter().any(|n| n.loss() == Some(LossCode::DroppedPackageItem)), "withdrawn with the rest");
    // Said by the add that stays.
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    let notices = s.notices_since(mark);
    assert!(notices.iter().any(|n| n.loss() == Some(LossCode::DroppedPackageItem)), "{notices:?}");
    // And not again by the next.
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    assert!(!s.notices_since(mark).iter().any(|n| n.loss() == Some(LossCode::DroppedPackageItem)));
}

#[test]
fn a_package_s_read_is_made_ahead_and_lands_in_the_command() {
    let dir = dir("package-ahead");
    let path = dir.0.join("Chile.ppkx");
    std::fs::write(&path, chile()).unwrap();
    let mut s = session(&dir);
    let ahead = crate::cmd::reads::read_ahead(&mut s, "layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    assert!(ahead.reads(), "the unpack and its datasets' reads are made on the read's thread");
    let read = ahead.run(&rustgis_analysis::control::Control::stoppable()).unwrap();
    assert!(dir.0.join("Packages/Chile").is_dir(), "unpacked on the read's thread");
    crate::cmd::reads::read_land(&mut s, read).unwrap();
    assert_eq!(s.map().layers.len(), 5, "{:?}", names(&s));
}

#[test]
fn a_style_beside_a_package_is_read_on_the_read_s_thread() {
    let dir = dir("package-style-ahead");
    let path = dir.0.join("Chile.ppkx");
    std::fs::write(&path, chile()).unwrap();
    let style = dir.0.join("Chile.qml");
    let p = json!({"path": path.display().to_string()});
    for (given, opacity) in [(true, 0.4), (false, 1.0)] {
        std::fs::write(&style, r#"<qgis version="3.40.0"><layerOpacity>0.4</layerOpacity></qgis>"#).unwrap();
        let mut s = session(&dir);
        let mut p = p.clone();
        p["qgisStyle"] = json!(given);
        let ahead = crate::cmd::reads::read_ahead(&mut s, "layer.addData", &p).unwrap();
        let read = ahead.run(&rustgis_analysis::control::Control::stoppable()).unwrap();
        // Gone before the read lands: the command has only what the read's thread read.
        std::fs::remove_file(&style).unwrap();
        crate::cmd::reads::read_land(&mut s, read).unwrap();
        let drawn: Vec<f64> = s.map().layers.iter().map(|l| f64::from(l.opacity())).collect();
        assert!(drawn.len() == 5 && drawn.iter().all(|o| (o - opacity).abs() < 1e-6), "qgisStyle {given}: {drawn:?}");
    }
}

#[test]
fn what_isn_t_a_package_or_a_project_says_so() {
    let dir = dir("package-bad");
    let mut s = session(&dir);
    for (ext, what) in PACKAGES {
        // Upper case too, as Windows names them.
        for name in [format!("Chile.{ext}"), format!("Chile.{}", ext.to_ascii_uppercase())] {
            let path = dir.0.join(&name);
            std::fs::write(&path, SEVEN_ZIP).unwrap();
            let path = path.display().to_string();
            let error = s.run("layer.addData", &json!({"path": path})).unwrap_err();
            assert!(error.contains(&name) && (error.contains("damaged") || error.contains("not an ArcGIS package")), "{error}");
            assert_eq!(
                s.run("project.open", &json!({"path": path})).unwrap_err(),
                format!(
                    "[error.unsupported-package] {path}: {what}: it isn't a RustGIS project; add it with Add Data (layer.addData), which unpacks it and adds the data it holds"
                )
            );
            // The browser's upload, refused before its bytes are decoded: it has nowhere to unpack.
            let bytes = json!({"fileName": name, "data": "N3q8ryccAAQ="});
            assert_eq!(
                s.run("layer.addDataBytes", &bytes).unwrap_err(),
                format!("[error.unsupported-package] {name}: unsupported file type: {what}{HOW}")
            );
        }
    }
    assert!(s.map().layers.is_empty());
}

/// The app's route: the address is left to it, and what landed is added as it was unpacked and
/// read off the window, or unpacked as it is added.
#[test]
fn a_package_the_app_downloaded_is_added_as_it_was_read() {
    use crate::cmd::raster::{download_page, read_download_package};
    let dir = dir("package-landed");
    let mut s = session(&dir);
    s.leave_downloads = true;
    let url = "https://example.org/d/Chile.PPKX?k=1";
    s.run("layer.addUrl", &json!({"url": url})).unwrap();
    assert_eq!(s.url_requests.len(), 1);
    let p = json!({"layer": "p30/chile/towns.geojson"});
    let (name, ..) = download_page(url, &p, &chile()).expect("read off the window");
    assert_eq!(name, "Chile.PPKX");
    let chosen = dir.0.join("Chosen");
    let read = read_download_package(&name, &chile(), Some(&chosen), &p).unwrap().unwrap();
    assert!(chosen.join("Chile").is_dir() && s.map().layers.is_empty());
    let id = s.download_started();
    assert!(s.download_landed_page(id, chile(), name.clone(), &p, read));
    // An option given as null, and a blank name, is one left out.
    let result = s.run("layer.addDownload", &json!({"id": id, "url": url, "layer": p["layer"], "x": null, "name": " "})).unwrap();
    assert_eq!(names(&s), ["towns"]);
    assert_eq!(result["package"]["folder"], json!(chosen.join("Chile").display().to_string()));
    // Read for some of its datasets, the read is taken for those and no others.
    let picked = json!({"layers": ["p30/chile/towns.geojson"]});
    let read = read_download_package(&name, &chile(), Some(&chosen), &picked).unwrap().unwrap();
    let id = s.download_started();
    assert!(s.download_landed_page(id, chile(), name.clone(), &picked, read));
    let result = s.run("layer.addDownload", &json!({"id": id, "url": url, "layers": picked["layers"]})).unwrap();
    assert_eq!((names(&s).len(), &result["package"]["folder"]), (2, &json!(chosen.join("Chile").display().to_string())));
    s.run("edit.undo", &json!({})).unwrap();
    let read = read_download_package(&name, &chile(), Some(&chosen), &picked).unwrap().unwrap();
    let id = s.download_started();
    assert!(s.download_landed_page(id, chile(), name.clone(), &picked, read));
    let other = json!(["commondata/userdata/capital.geojson"]);
    s.run("layer.addDownload", &json!({"id": id, "url": url, "layers": other})).unwrap();
    assert!(names(&s).len() == 2 && names(&s).iter().any(|n| n == "capital"), "{:?}", names(&s));
    s.run("edit.undo", &json!({})).unwrap();
    // Nor for one asked for under another name.
    let read = read_download_package(&name, &chile(), Some(&chosen), &p).unwrap().unwrap();
    let id = s.download_started();
    assert!(s.download_landed_page(id, chile(), name.clone(), &p, read));
    s.run("layer.addDownload", &json!({"id": id, "url": url, "layer": p["layer"], "name": "Ports"})).unwrap();
    assert!(names(&s).len() == 2 && names(&s).iter().any(|n| n == "Ports"), "{:?}", names(&s));
    s.run("edit.undo", &json!({})).unwrap();
    let id = s.download_started();
    assert!(s.download_landed(id, chile()));
    s.run("layer.addDownload", &json!({"id": id, "url": url})).unwrap();
    assert_eq!(names(&s).len(), 6);
    assert!(dir.0.join("Packages").join("Chile").is_dir());
    assert!(s.work.downloaded.is_empty() && s.work.landed_pages.is_empty());
    // Any other file isn't one, and with no folder to unpack to a package says so.
    assert!(read_download_package("a.zip", &chile(), None, &p).is_none());
    let error = read_download_package(&name, &chile(), None, &p).unwrap().err().unwrap();
    assert!(error.contains("there is no folder to unpack packages to"), "{error}");
}

/// Unpacking writes to a folder on this computer: asked of a package's address, `layer.addUrl`
/// reaches files too.
#[test]
fn a_package_s_address_reaches_files_as_well_as_the_network() {
    use crate::policy::Effect;
    let spec = crate::cmd::spec("layer.addUrl").unwrap();
    let reach = |url: &str| spec.param_effects.map(|extra| extra(&json!({"url": url}))).unwrap();
    assert!(reach(" https://example.org/d/Chile.ppkx?k=1").contains(Effect::Files));
    assert!(!reach("https://example.org/d/towns.geojson?like=Chile.ppkx").contains(Effect::Files));
}

#[test]
fn a_layer_is_picked_by_the_name_its_dataset_lists() {
    let dir = dir("package-city");
    let path = dir.0.join("City.mpkx");
    let model = r#"{"type":"CityJSON","version":"2.0","transform":{"scale":[1,1,1],"translate":[0,0,0]},"vertices":[[0,0,0],[10,0,0],[10,10,0],[0,10,0]],"CityObjects":{"r":{"type":"Road","geometry":[{"type":"MultiPoint","lod":"0","boundaries":[0,1]}]},"b":{"type":"Building","geometry":[{"type":"MultiSurface","lod":"0","boundaries":[[[0,1,2,3]]]}]}}}"#;
    std::fs::write(
        &path,
        package(&[
            ("esriinfo/item.pkinfo", &PKINFO.replace("Project Package", "Map Package")),
            ("p30/m.city.json", model),
            ("p30/towns.geojson", &point("A", 1.0, 2.0)),
        ]),
    )
    .unwrap();
    let mut s = session(&dir);
    let listed = s.run("info.fileLayers", &json!({"path": path.display().to_string()})).unwrap();
    let layers: Vec<&str> = listed["layers"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(layers.contains(&"p30/m.city.json/m Road"), "{layers:?}");
    // A layer the model lists is added by that name.
    s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": "p30/m.city.json/m Road"})).unwrap();
    assert_eq!(s.map().layers.len(), 1, "{:?}", names(&s));
    // One it doesn't list, or anything after a GeoJSON's name, is refused with what the package holds.
    for wrong in ["p30/m.city.json/m Lake", "p30/towns.geojson/nothing"] {
        let error = s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": wrong})).unwrap_err();
        assert!(error.contains(&format!("no layer '{wrong}' in the package (it holds:")), "{error}");
    }
    assert_eq!(s.map().layers.len(), 1);
}

const CITY_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<core:CityModel xmlns:core="http://www.opengis.net/citygml/2.0" xmlns:bldg="http://www.opengis.net/citygml/building/2.0" xmlns:gml="http://www.opengis.net/gml">
<gml:boundedBy><gml:Envelope srsName="EPSG:4326" srsDimension="3"><gml:lowerCorner>0 0 0</gml:lowerCorner><gml:upperCorner>1 1 5</gml:upperCorner></gml:Envelope></gml:boundedBy>
<core:cityObjectMember><bldg:Building gml:id="b1"><bldg:boundedBy><bldg:GroundSurface><bldg:lod2MultiSurface><gml:MultiSurface><gml:surfaceMember><gml:Polygon gml:id="p1"><gml:exterior><gml:LinearRing><gml:posList>0 0 0 1 0 0 1 1 0 0 1 0 0 0 0</gml:posList></gml:LinearRing></gml:exterior></gml:Polygon></gml:surfaceMember></gml:MultiSurface></bldg:lod2MultiSurface></bldg:GroundSurface></bldg:boundedBy></bldg:Building></core:cityObjectMember>
</core:CityModel>"#;

#[test]
fn a_citygml_xml_in_a_package_is_listed_found_by_layer_and_added() {
    let dir = dir("package-citygml-xml");
    let path = dir.0.join("City.mpkx");
    std::fs::write(
        &path,
        package(&[
            ("esriinfo/item.pkinfo", &PKINFO.replace("Project Package", "Map Package")),
            ("p30/city.xml", CITY_XML),
            ("p30/notes.xml", "<notes/>"),
            ("p30/towns.geojson", &point("A", 1.0, 2.0)),
        ]),
    )
    .unwrap();
    let mut s = session(&dir);
    // The other XML is counted and said (by the listing, once a session), the model isn't.
    let mark = s.notice_mark();
    let listed = s.run("info.fileLayers", &json!({"path": path.display().to_string()})).unwrap();
    let layers: Vec<&str> = listed["layers"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert_eq!(layers, ["p30/city.xml", "p30/towns.geojson"]);
    assert!(listed.get("unlistedSaid").is_none(), "the model's layers were listed: {listed}");
    let notices = s.notices_since(mark);
    let said = notices.iter().find(|n| n.loss() == Some(LossCode::DroppedPackageData)).map(|n| n.text.clone()).unwrap_or_default();
    assert!(said.contains("1 file no reader of RustGIS opens"), "{notices:?}");
    // Added with the rest, or by its name.
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    assert_eq!(names(&s).len(), 2, "the model's layer and the towns: {:?}", names(&s));
    s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": "p30/city.xml"})).unwrap();
    assert_eq!(s.map().layers.len(), 3, "{:?}", names(&s));
    let error = s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": "p30/city.xml/Nothing"})).unwrap_err();
    assert!(error.contains("no layer 'p30/city.xml/Nothing' in the package (it holds:"), "{error}");
}

#[test]
fn a_package_of_metadata_and_other_xml_lists_no_model() {
    let dir = dir("package-other-xml");
    let path = dir.0.join("Other.lpkx");
    std::fs::write(
        &path,
        package(&[
            ("esriinfo/item.pkinfo", &PKINFO.replace("Project Package", "Layer Package")),
            ("p30/notes.xml", "<notes/>"),
            ("p30/towns.geojson", &point("A", 1.0, 2.0)),
            ("p30/towns.geojson.xml", "<metadata/>"),
        ]),
    )
    .unwrap();
    let mut s = session(&dir);
    let mark = s.notice_mark();
    let listed = s.run("info.fileLayers", &json!({"path": path.display().to_string()})).unwrap();
    let layers: Vec<&str> = listed["layers"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert_eq!(layers, ["p30/towns.geojson"]);
    let notices = s.notices_since(mark);
    let said = notices.iter().find(|n| n.loss() == Some(LossCode::DroppedPackageData)).map(|n| n.text.clone()).unwrap_or_default();
    assert!(said.contains("1 file no reader of RustGIS opens"), "{notices:?}");
}

#[test]
fn a_text_file_in_a_package_is_counted_and_added_by_itself() {
    let dir = dir("package-text");
    let path = dir.0.join("Stations.lpkx");
    std::fs::write(
        &path,
        package(&[
            ("esriinfo/item.pkinfo", &PKINFO.replace("Project Package", "Layer Package")),
            ("p30/stations.txt", "id,name,x,y\n1,A,10,20\n2,B,11,21\n"),
            ("p30/readme.txt", "Surveyed in 2019, by Ana, Luis and Pedro.\nChecked, approved, filed.\n"),
            ("p30/towns.geojson", &point("A", 1.0, 2.0)),
        ]),
    )
    .unwrap();
    let mut s = session(&dir);
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    // Neither text file is added with the rest; both are said, with how to add one.
    assert_eq!(names(&s), ["towns"]);
    let notices = s.notices_since(mark);
    let said = notices.iter().find(|n| n.loss() == Some(LossCode::DroppedPackageData)).map(|n| n.text.clone()).unwrap_or_default();
    assert!(
        said.contains("2 text files, which may be tables: add each by itself to read it as one") && said.contains("\"layer\""),
        "{notices:?}"
    );
    // By itself, by its path in the package, it is read as a table.
    s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": "p30/stations.txt"})).unwrap();
    assert_eq!(s.map().layers.len(), 2, "{:?}", names(&s));
    // Not a path out of the folder.
    let out = s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": "../Stations.lpkx"})).unwrap_err();
    assert!(out.contains("no layer '../Stations.lpkx' in the package"), "{out}");
}

/// Makes `link` a link to the folder `to`: a junction on Windows, which needs no privilege.
fn link_folder(to: &std::path::Path, link: &std::path::Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, link).unwrap();
    #[cfg(windows)]
    {
        // `mklink` takes a forward slash for the start of an option.
        let native = |p: &std::path::Path| p.components().collect::<std::path::PathBuf>();
        let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(native(link)).arg(native(to)).output().unwrap();
        assert!(made.status.success(), "{made:?}");
    }
}

#[test]
fn a_file_named_by_itself_is_not_read_through_a_link_out_of_the_package() {
    let dir = dir("package-link");
    let path = dir.0.join("Stations.lpkx");
    let table = "id,name,x,y\n1,A,10,20\n2,B,11,21\n";
    std::fs::write(
        &path,
        package(&[
            ("esriinfo/item.pkinfo", &PKINFO.replace("Project Package", "Layer Package")),
            ("p30/sub/stations.txt", table),
            ("p30/towns.geojson", &point("A", 1.0, 2.0)),
        ]),
    )
    .unwrap();
    let mut s = session(&dir);
    s.run("info.fileLayers", &json!({"path": path.display().to_string()})).unwrap();
    // The unpacked folder is the user's, and reused: a link put in it since leads out of it.
    let outside = dir.0.join("outside/deep");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(dir.0.join("outside/secret.txt"), table).unwrap();
    std::fs::write(outside.join("secret.txt"), table).unwrap();
    link_folder(&dir.0.join("outside"), &dir.0.join("Packages/Stations/p30/alias"));
    for through in ["p30/alias/secret.txt", "p30/alias/deep/secret.txt"] {
        let error = s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": through})).unwrap_err();
        assert!(error.contains(&format!("no layer '{through}' in the package")), "{error}");
    }
    assert!(s.map().layers.is_empty(), "{:?}", names(&s));
    // A file in a folder of the package's own is still added.
    s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": "p30/sub/stations.txt"})).unwrap();
    assert_eq!(s.map().layers.len(), 1, "{:?}", names(&s));
}

#[test]
fn a_package_s_left_out_parts_are_said_once_however_often_it_is_listed() {
    let dir = dir("package-said-once");
    let path = dir.0.join("Chile.ppkx");
    std::fs::write(&path, chile()).unwrap();
    let mut s = session(&dir);
    let p = json!({"path": path.display().to_string()});
    let said = |s: &crate::Session, mark| s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedPackageItem)).count();
    let mark = s.notice_mark();
    s.run("info.fileLayers", &p).unwrap();
    assert_eq!(said(&s, mark), 1, "said by the first listing");
    let mark = s.notice_mark();
    s.run("info.fileLayers", &p).unwrap();
    s.run("layer.addData", &p).unwrap();
    assert_eq!(said(&s, mark), 0, "not again by another listing or the add");
}

#[test]
fn a_package_of_a_text_table_alone_says_how_to_add_it() {
    let dir = dir("package-text-alone");
    let path = dir.0.join("Gauges.lpkx");
    std::fs::write(
        &path,
        package(&[
            ("esriinfo/item.pkinfo", &PKINFO.replace("Project Package", "Layer Package")),
            ("p30/stations.txt", "id,name,x,y\n1,A,10,20\n2,B,11,21\n"),
        ]),
    )
    .unwrap();
    let mut s = session(&dir);
    // Whole, it says what it holds and how to add it.
    let error = s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap_err();
    assert!(error.contains("holds no dataset RustGIS adds with the rest, but 1 text file, which may be a table"), "{error}");
    assert!(error.contains("\"layer\" and its path in the package"), "{error}");
    // By its path, it is added.
    s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": "p30/stations.txt"})).unwrap();
    assert_eq!(s.map().layers.len(), 1, "{:?}", names(&s));
}

#[test]
fn datasets_whose_layers_can_t_be_listed_are_said_in_one_notice() {
    let dir = dir("package-unlisted");
    let path = dir.0.join("Broken.ppkx");
    std::fs::write(
        &path,
        package(&[
            ("esriinfo/item.pkinfo", PKINFO),
            ("p30/a.gpkg", "not a GeoPackage"),
            ("p30/b.gpkg", "not one either"),
            ("p30/towns.geojson", &point("A", 1.0, 2.0)),
        ]),
    )
    .unwrap();
    let mut s = session(&dir);
    let mark = s.notice_mark();
    let listed = s.run("info.fileLayers", &json!({"path": path.display().to_string()})).unwrap();
    assert_eq!(listed["count"], 3, "{listed}");
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).filter(|t| t.contains("couldn't be listed")).collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("the layers of 2 datasets couldn't be listed") && said[0].contains("p30/a.gpkg") && said[0].contains("p30/b.gpkg")
    );
    // In the answer too, for the layer picker, whose listing's notices nobody reads.
    assert_eq!(listed["unlistedSaid"], said[0]);
    // Added whole, with no picker to say it, the add says they weren't added.
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    let notices = s.notices_since(mark);
    assert!(
        notices.iter().any(|n| n.text.contains("2 of its datasets weren't added; the first, p30/a.gpkg") && n.loss().is_some()),
        "{notices:?}"
    );
}

/// The text a listing gives in its answer is the notice's, redacted as it is.
#[test]
fn what_couldn_t_be_listed_is_answered_as_its_notice_says_it() {
    let dir = dir("package-unlisted-secret");
    let path = dir.0.join("Broken.ppkx");
    let towns = point("A", 1.0, 2.0);
    std::fs::write(
        &path,
        package(&[
            ("esriinfo/item.pkinfo", PKINFO),
            ("p30/roads password=hunter2.gpkg", "not a GeoPackage"),
            ("p30/towns.geojson", &towns),
        ]),
    )
    .unwrap();
    let mut s = session(&dir);
    let mark = s.notice_mark();
    let listed = s.run("info.fileLayers", &json!({"path": path.display().to_string()})).unwrap();
    let said = listed["unlistedSaid"].as_str().unwrap();
    assert!(said.contains("couldn't be listed") && !said.contains("hunter2"), "{said}");
    assert!(s.notices_since(mark).iter().any(|n| n.text == said), "{said}: {:?}", s.notices_since(mark));
}

#[test]
fn package_code_keeps_valid_uploads_and_other_read_failures_separate() {
    use rustgis_data::error::ErrorCode;
    let mut s = Session::new(Project::default());
    s.run("layer.addDataText", &json!({"fileName": "accepted.csv", "text": "lon,lat\n1,2\n"})).unwrap();
    assert_eq!(s.map().layers.len(), 1);
    for (name, text) in [("bad.geojson", "not JSON"), ("unknown.bin", "not a vector file")] {
        let error = s.run("layer.addDataText", &json!({"fileName": name, "text": text})).unwrap_err();
        assert_ne!(ErrorCode::from_message(&error), Some(ErrorCode::UnsupportedPackage), "{error}");
    }
    // The broad typed variant also represents unsupported operations and CRS, and stays plain.
    let unrelated = rustgis_data::DataError::Unsupported("operation or CRS".into());
    assert_eq!(unrelated.code(), None);
    assert_eq!(unrelated.to_string(), "unsupported file type: operation or CRS");
}

#[test]
fn a_package_without_data_says_so_each_time_it_is_opened() {
    let dir = dir("package-no-data");
    let path = dir.0.join("Services.lpkx");
    std::fs::write(
        &path,
        package(&[("esriinfo/item.pkinfo", &PKINFO.replace("Project Package", "Layer Package")), ("p30/services.lyrx", "layer")]),
    )
    .unwrap();
    let mut s = session(&dir);
    let p = json!({"path": path.display().to_string()});
    // The second open finds the folder the first unpacked, which never held data either.
    for opened in ["first", "second"] {
        let error = s.run("layer.addData", &p).unwrap_err();
        assert!(error.contains("holds no data RustGIS opens"), "{opened}: {error}");
    }
}

#[test]
fn a_name_is_the_one_dataset_s_or_is_said_to_be_set_aside() {
    let dir = dir("package-name");
    let path = dir.0.join("Chile.ppkx");
    std::fs::write(&path, chile()).unwrap();
    let mut s = session(&dir);
    let mut p = json!({"path": path.display().to_string(), "layer": "p30/chile/towns.geojson", "name": "Cities"});
    let mark = s.notice_mark();
    s.run("layer.addData", &p).unwrap();
    assert_eq!(names(&s), ["Cities"]);
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("was not used")), "{:?}", s.notices_since(mark));
    // Of the several a whole package adds, each keeps its own.
    p.as_object_mut().unwrap().remove("layer");
    let mark = s.notice_mark();
    s.run("layer.addData", &p).unwrap();
    assert_eq!(names(&s).iter().filter(|n| *n == "Cities").count(), 1, "{:?}", names(&s));
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("name 'Cities' was not used")), "{:?}", s.notices_since(mark));
}

#[test]
fn a_raster_gdal_reads_is_listed_by_its_name_and_its_subdataset_is_gdal_s_to_find() {
    let dir = dir("package-gdal");
    let path = dir.0.join("Climate.mpkx");
    std::fs::write(
        &path,
        package(&[
            ("esriinfo/item.pkinfo", &PKINFO.replace("Project Package", "Map Package")),
            ("p30/elevation.img", "not an image"),
            ("p30/climate.nc", "not a netCDF file"),
        ]),
    )
    .unwrap();
    let mut s = session(&dir);
    let mark = s.notice_mark();
    let listed = s.run("info.fileLayers", &json!({"path": path.display().to_string()})).unwrap();
    assert_eq!(listed["layers"], json!(["p30/climate.nc", "p30/elevation.img"]));
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("couldn't be listed")), "{:?}", s.notices_since(mark));
    // As for the file added by itself: what its reader says of it, or that GDAL isn't installed.
    let whole = s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": "p30/climate.nc/temp"})).unwrap_err();
    let file = dir.0.join("Packages/Climate/p30/climate.nc");
    let alone = s.run("layer.addData", &json!({"path": file.display().to_string(), "layer": "temp"})).unwrap_err();
    let reason = |e: &str| e.rsplit("climate.nc: ").next().unwrap().to_string();
    assert_eq!(reason(&whole), reason(&alone));
}

#[test]
fn a_geodatabase_outside_the_folders_taken_is_added_by_its_path() {
    let dir = dir("package-outside-gdb");
    let path = dir.0.join("Roads.mpkx");
    std::fs::write(
        &path,
        package(&[
            ("esriinfo/item.pkinfo", &PKINFO.replace("Project Package", "Map Package")),
            ("p30/towns.geojson", &point("A", 1.0, 2.0)),
            ("extras/roads.gdb/a00000001.gdbtable", "not a table"),
            ("extras/roads.gdb/a00000001.gdbtablx", "not an index"),
            ("extras/notes/readme.md", "notes"),
        ]),
    )
    .unwrap();
    let mut s = session(&dir);
    let add = |s: &mut Session, layer: &str| s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": layer}));
    // Found, and refused as the junk it is, not as something the package doesn't hold.
    let error = add(&mut s, "extras/roads.gdb").unwrap_err();
    assert!(error.contains("Roads.mpkx: extras/roads.gdb: "), "{error}");
    // Another folder isn't a dataset.
    assert!(add(&mut s, "extras/notes").unwrap_err().contains("no layer 'extras/notes' in the package"));
}

#[test]
fn a_package_that_isn_t_there_keeps_the_error_s_code() {
    let dir = dir("package-missing");
    let mut s = session(&dir);
    let error = s.run("layer.addData", &json!({"path": dir.0.join("Gone.ppkx").display().to_string()})).unwrap_err();
    assert_eq!(rustgis_data::error::ErrorCode::from_message(&error), Some(rustgis_data::error::ErrorCode::FileNotFound), "{error}");
    assert!(error.contains("Gone.ppkx"), "{error}");
}

#[test]
fn a_package_inside_a_package_is_not_unpacked_by_the_command() {
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod};
    let dir = dir("package-nested");
    let path = dir.0.join("Outer.ppkx");
    let towns = point("A", 1.0, 2.0);
    let mut w = ArchiveWriter::new(std::io::Cursor::new(Vec::new())).unwrap();
    w.set_content_methods(vec![EncoderMethod::LZMA.into()]);
    let files =
        [("esriinfo/item.pkinfo", PKINFO.as_bytes().to_vec()), ("p30/towns.geojson", towns.into_bytes()), ("p30/nested.ppkx", chile())];
    for (name, bytes) in files {
        w.push_archive_entry(ArchiveEntry::new_file(name), Some(std::io::Cursor::new(bytes))).unwrap();
    }
    std::fs::write(&path, w.finish().unwrap().into_inner()).unwrap();
    let mut s = session(&dir);
    // Not one of the layers offered.
    let listed = s.run("info.fileLayers", &json!({"path": path.display().to_string()})).unwrap();
    assert_eq!(listed["layers"], json!(["p30/towns.geojson"]));
    // Named, it is refused with where it is, and nothing is unpacked from it.
    let p = json!({"path": path.display().to_string(), "layer": "p30/nested.ppkx"});
    let error = s.run("layer.addData", &p).unwrap_err();
    let inside = dir.0.join("Packages").join("Outer").join("p30").join("nested.ppkx");
    assert!(error.contains("p30/nested.ppkx is a package of its own") && error.contains(&inside.display().to_string()), "{error}");
    assert!(!dir.0.join("Packages/nested").exists());
    assert!(s.map().layers.is_empty(), "{:?}", names(&s));
    // Added by itself from there, as the error says, it opens.
    s.run("layer.addData", &json!({"path": inside.display().to_string()})).unwrap();
    assert_eq!(s.map().layers.len(), 5, "{:?}", names(&s));
}

/// Cancelled while a later dataset is read in the command (the command line, Python), nothing of
/// the package stays: the layers added before it go with the command.
#[test]
fn a_cancel_at_any_dataset_adds_nothing_of_the_package() {
    use rustgis_analysis::control::Control;
    let dir = dir("package-cancel");
    let path = dir.0.join("Towns.lpkx");
    let (a, b, c) = (point("A", 1.0, 2.0), point("B", 2.0, 2.0), point("C", 3.0, 2.0));
    std::fs::write(
        &path,
        package(&[("esriinfo/item.pkinfo", PKINFO), ("p30/a.geojson", &a), ("p30/b.geojson", &b), ("p30/c.geojson", &c)]),
    )
    .unwrap();
    let p = json!({"path": path.display().to_string()});
    for n in 1..=256 {
        let mut s = session(&dir);
        let control = Control::cancelled_at_look(n);
        let mut ran = None;
        let _ = rustgis_analysis::run_under("Add Data", &control, || {
            ran = Some(s.run("layer.addData", &p));
            Ok(())
        });
        if !control.is_cancelled() {
            assert!(n > 3, "looked at between datasets");
            assert_eq!(s.map().layers.len(), 3);
            return;
        }
        assert!(ran.is_some_and(|r| r.is_err_and(|e| e.contains("cancelled"))), "look {n}");
        assert!(s.map().layers.is_empty(), "look {n}: {:?}", names(&s));
        assert!(!s.can_undo(), "look {n}");
    }
    panic!("never ran to the end");
}

#[test]
fn another_package_in_the_same_folder_says_what_it_leaves_out() {
    let dir = dir("package-same-folder");
    let path = dir.0.join("Roads.mpkx");
    let towns = point("A", 1.0, 2.0);
    let write = |tool: &str| {
        std::fs::write(&path, package(&[("esriinfo/item.pkinfo", PKINFO), ("p30/towns.geojson", &towns), (tool, "x")])).unwrap();
    };
    let mut s = session(&dir);
    let p = json!({"path": path.display().to_string()});
    let said = |s: &mut Session| {
        let mark = s.notice_mark();
        s.run("layer.addData", &p).unwrap();
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedPackageItem)).count()
    };
    write("p30/a.atbx");
    assert_eq!((said(&mut s), said(&mut s)), (1, 0));
    // The same package unpacked again, its folder removed: already said.
    std::fs::remove_dir_all(dir.0.join("Packages/Roads")).unwrap();
    assert_eq!(said(&mut s), 0);
    // Another takes the folder, unpacked by a session listing it first, as the layer picker does.
    std::fs::remove_dir_all(dir.0.join("Packages/Roads")).unwrap();
    write("p30/b.stylx");
    session(&dir).run("info.fileLayers", &json!({"path": path.display().to_string()})).unwrap();
    assert_eq!((said(&mut s), said(&mut s)), (1, 0));
}

#[test]
fn adding_it_by_itself_is_advised_only_of_what_may_open() {
    let towns = point("A", 1.0, 2.0);
    for (file, advised) in [("p30/legacy.mdb", false), ("p30/stations.txt", true), ("extras/more.geojson", true)] {
        let dir = dir("package-advice");
        let path = dir.0.join("Legacy.mpkx");
        std::fs::write(&path, package(&[("esriinfo/item.pkinfo", PKINFO), ("p30/towns.geojson", &towns), (file, &towns)])).unwrap();
        let mut s = session(&dir);
        let mark = s.notice_mark();
        s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
        let notices = s.notices_since(mark);
        let said = notices.iter().find(|n| n.loss() == Some(LossCode::DroppedPackageData)).map(|n| n.text.clone()).unwrap_or_default();
        assert!(said.contains(" left out; ") && said.contains("folder the package was unpacked to"), "{file}: {notices:?}");
        assert_eq!(said.contains("with \"layer\""), advised, "{file}: {said}");
    }
}

#[test]
fn a_style_beside_a_dataset_in_a_package_is_said_to_be_left_out() {
    let dir = dir("package-dataset-style");
    let path = dir.0.join("Towns.lpkx");
    let towns = point("A", 1.0, 2.0);
    let style = r#"<qgis version="3.40.0"><layerOpacity>0.4</layerOpacity></qgis>"#;
    std::fs::write(&path, package(&[("esriinfo/item.pkinfo", PKINFO), ("p30/towns.geojson", &towns), ("p30/towns.qml", style)])).unwrap();
    // The package's own style, applied, isn't one left out.
    std::fs::write(dir.0.join("Towns.qml"), style).unwrap();
    let mut s = session(&dir);
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    let notices = s.notices_since(mark);
    let said: Vec<_> = notices.iter().filter(|n| n.loss() == Some(LossCode::DroppedPackageItem)).map(|n| n.text.as_str()).collect();
    assert_eq!(said, ["Towns.lpkx: 1 style left out; its data is added without them"], "{notices:?}");
    // A link named like a geodatabase isn't a dataset: the style beside it isn't one's.
    let p30 = dir.0.join("Packages/Towns/p30");
    std::fs::create_dir(dir.0.join("elsewhere")).unwrap();
    link_folder(&dir.0.join("elsewhere"), &p30.join("roads.gdb"));
    std::fs::write(p30.join("roads.qml"), style).unwrap();
    let mut s = session(&dir);
    let mark = s.notice_mark();
    s.run("info.fileLayers", &json!({"path": path.display().to_string()})).unwrap();
    let notices = s.notices_since(mark);
    assert!(notices.iter().any(|n| n.text.contains("Towns.lpkx: 1 style left out")), "{notices:?}");
}

/// Datasets whose errors are too long to say together are still counted, with the first few whole.
#[test]
fn datasets_under_a_long_path_that_can_t_be_listed_are_still_counted() {
    let dir = dir("package-unlisted-long");
    let path = dir.0.join("Broken.ppkx");
    let towns = point("A", 1.0, 2.0);
    let deep = ["a", "b", "c", "d"].map(|part| part.repeat(190)).join("/");
    let names: Vec<String> = (0..12).map(|i| format!("p30/{deep}/broken{i:02}.gpkg")).collect();
    let mut files = vec![("esriinfo/item.pkinfo", PKINFO), ("p30/towns.geojson", towns.as_str())];
    files.extend(names.iter().map(|name| (name.as_str(), "not a GeoPackage")));
    std::fs::write(&path, package(&files)).unwrap();
    let mut s = session(&dir);
    let mark = s.notice_mark();
    let listed = s.run("info.fileLayers", &json!({"path": path.display().to_string()})).unwrap();
    let said = listed["unlistedSaid"].as_str().unwrap();
    assert!(said.contains("the layers of 12 datasets couldn't be listed"), "{said}");
    assert!(said.contains("broken00.gpkg (") && said.contains("broken01.gpkg (") && said.ends_with("; …"), "{said}");
    assert!(s.notices_since(mark).iter().any(|n| n.text == said), "{said}");
}

/// A text file may be a table: added by itself it takes the style beside it, so a package's is
/// said to be left out as the text file is.
#[test]
fn a_style_beside_a_text_file_in_a_package_is_said_to_be_left_out() {
    let dir = dir("package-text-style");
    let path = dir.0.join("Stations.lpkx");
    let table = "id,name,x,y\n1,A,10,20\n2,B,11,21\n";
    let style = r#"<qgis version="3.40.0"><layerOpacity>0.4</layerOpacity></qgis>"#;
    let towns = point("A", 1.0, 2.0);
    let files =
        [("esriinfo/item.pkinfo", PKINFO), ("p30/towns.geojson", towns.as_str()), ("p30/stations.txt", table), ("p30/stations.qml", style)];
    std::fs::write(&path, package(&files)).unwrap();
    let mut s = session(&dir);
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    // By itself, from the folder the package was unpacked to, its style is applied.
    let file = dir.0.join("Packages/Stations/p30/stations.txt");
    let added = s.run("layer.addData", &json!({"path": file.display().to_string()})).unwrap();
    assert!(added["qgisStyle"]["file"].as_str().is_some_and(|f| f.ends_with("stations.qml")), "{added}");
    let opacity = s.map().layers.iter().find(|l| l.name == "stations").map_or(1.0, |l| l.opacity());
    assert!((opacity - 0.4).abs() < 1e-6, "{opacity}: {added}");
    assert!(said.iter().any(|text| text == "Stations.lpkx: 1 style left out; its data is added without them"), "{said:?}");
}

/// A package of three GeoJSON files, `a`, `b` and `c`, written to `dir`.
fn three_datasets(dir: &Dir) -> String {
    let path = dir.0.join("Towns.lpkx");
    let (a, b, c) = (point("A", 1.0, 2.0), point("B", 2.0, 2.0), point("C", 3.0, 2.0));
    std::fs::write(
        &path,
        package(&[("esriinfo/item.pkinfo", PKINFO), ("p30/a.geojson", &a), ("p30/b.geojson", &b), ("p30/c.geojson", &c)]),
    )
    .unwrap();
    path.display().to_string()
}

/// Several datasets of a package named in one request are one command: one Undo step takes them
/// all away (#4652), and the ones not named aren't added.
#[test]
fn layers_name_several_datasets_of_a_package_in_one_undo_step() {
    let dir = dir("package-layers");
    let path = three_datasets(&dir);
    let mut s = session(&dir);
    let result = s.run("layer.addData", &json!({"path": path, "layers": ["p30/a.geojson", "p30/b.geojson"]})).unwrap();
    assert_eq!(names(&s), ["a", "b"], "only the datasets named");
    assert_eq!(result["added"].as_array().map(Vec::len), Some(2));
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.map().layers.is_empty(), "{:?}", names(&s));
    assert!(!s.can_undo(), "one step for the whole selection");
}

/// A name that isn't there is said and the others are added; a clean selection says nothing of
/// the kind, and one whose names are all missing adds nothing (and leaves no Undo step).
#[test]
fn a_layer_of_a_selection_that_fails_is_said_and_the_others_are_added() {
    let dir = dir("package-layers-failed");
    let path = three_datasets(&dir);
    let mut s = session(&dir);
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path, "layers": ["p30/a.geojson", "p30/b.geojson"]})).unwrap();
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("wasn't added")), "{:?}", s.notices_since(mark));
    s.run("edit.undo", &Value::Null).unwrap();

    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path, "layers": ["p30/a.geojson", "p30/missing.geojson", "p30/nothing.geojson"]})).unwrap();
    assert_eq!(names(&s), ["a"]);
    let notices = s.notices_since(mark);
    let said = notices.iter().find(|n| n.text.contains("of its datasets weren't added")).unwrap_or_else(|| panic!("{notices:?}"));
    assert_eq!(said.loss(), Some(LossCode::DroppedFeature));
    assert!(
        said.text.contains("2 of its datasets weren't added; the first, p30/missing.geojson: no layer of that name in the package"),
        "{}",
        said.text
    );
    s.run("edit.undo", &Value::Null).unwrap();

    let error = s.run("layer.addData", &json!({"path": path, "layers": ["p30/x.geojson", "p30/y.geojson"]})).unwrap_err();
    assert!(error.contains("p30/x.geojson: no layer of that name in the package (it holds: p30/a.geojson"), "{error}");
    assert!(s.map().layers.is_empty() && !s.can_undo());
    // One by "layer" keeps its own error.
    let error = s.run("layer.addData", &json!({"path": path, "layer": "p30/x.geojson"})).unwrap_err();
    assert!(error.contains("no layer 'p30/x.geojson' in the package (it holds:"), "{error}");
}

/// A name that is spelled another way, or twice, is one layer, and the name given is set aside
/// for several, as for a package added whole.
#[test]
fn a_selection_adds_each_dataset_once() {
    let dir = dir("package-layers-once");
    let path = three_datasets(&dir);
    let mut s = session(&dir);
    s.run("layer.addData", &json!({"path": path, "layers": ["p30/a.geojson", "P30\\A.GEOJSON", " p30/b.geojson "], "name": "ignored"}))
        .unwrap();
    assert_eq!(names(&s), ["a", "b"]);
}

/// What `"layers"` can't be is refused, whole and with what to do, and nothing is added.
#[test]
fn layers_that_are_not_a_list_of_names_are_refused() {
    let dir = dir("package-layers-hostile");
    let path = three_datasets(&dir);
    let mut s = session(&dir);
    for (layers, said) in [
        (json!("p30/a.geojson"), "\"layers\" is a list of names"),
        (json!([1e300]), "\"layers\" is a list of names"),
        (json!([null]), "\"layers\" is a list of names"),
        (json!([["p30/a.geojson"]]), "\"layers\" is a list of names"),
        (json!([]), "\"layers\" is empty"),
        (json!(["p30/a.geojson", "  "]), "\"layers\" holds a blank name"),
    ] {
        let error = s.run("layer.addData", &json!({"path": path, "layers": layers})).unwrap_err();
        assert!(error.contains(said), "{layers}: {error}");
        assert!(s.map().layers.is_empty() && !s.can_undo(), "{layers}");
    }
    for bad_layer in [json!("p30/a.geojson"), json!(5), json!(true), json!({})] {
        let error = s.run("layer.addData", &json!({"path": path, "layer": bad_layer, "layers": ["p30/b.geojson"]})).unwrap_err();
        assert!(error.contains("\"layer\" and \"layers\" were both given; give one"), "{bad_layer}: {error}");
    }
    // Null and blank strings are treated as omitted.
    s.run("layer.addData", &json!({"path": path, "layers": null, "layer": "p30/c.geojson"})).unwrap();
    assert_eq!(names(&s), ["c"]);
    s.run("edit.undo", &Value::Null).unwrap();
    s.run("layer.addData", &json!({"path": path, "layer": "  ", "layers": ["p30/c.geojson"]})).unwrap();
    assert_eq!(names(&s), ["c"]);
}

/// A hundred thousand layers of one dataset that can't be listed: it is listed (and fails) once,
/// not for each name, so the request ends in moments; the one dataset that is fine is added and
/// the rest are said in one notice. (Listed for each name it takes over twenty seconds.)
#[test]
fn a_hundred_thousand_layers_of_an_unlistable_dataset_are_said_once_and_quickly() {
    let dir = dir("package-layers-many");
    let path = dir.0.join("Many.mpkx");
    std::fs::write(
        &path,
        package(&[("esriinfo/item.pkinfo", PKINFO), ("p30/a.geojson", &point("A", 1.0, 2.0)), ("p30/bad.gpkg", "not a GeoPackage")]),
    )
    .unwrap();
    let mut s = session(&dir);
    let mut layers: Vec<String> = (0..100_000).map(|i| format!("p30/bad.gpkg/n{i}")).collect();
    layers.push("p30/a.geojson".into());
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path.display().to_string(), "layers": layers})).unwrap();
    assert_eq!(names(&s), ["a"]);
    let notices = s.notices_since(mark);
    let said: Vec<_> =
        notices.iter().filter(|n| n.text.contains("100000 of its datasets weren't added; the first, p30/bad.gpkg/n0: ")).collect();
    assert_eq!(said.len(), 1, "{notices:?}");
    assert_eq!(said[0].loss(), Some(LossCode::DroppedFeature));
}

/// A package of its own named in a list is said, with where it is, and the others are added.
#[test]
fn a_package_inside_a_package_named_in_a_list_is_said_and_not_unpacked() {
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod};
    let dir = dir("package-layers-nested");
    let path = dir.0.join("Outer.ppkx");
    let mut w = ArchiveWriter::new(std::io::Cursor::new(Vec::new())).unwrap();
    w.set_content_methods(vec![EncoderMethod::LZMA.into()]);
    for (name, bytes) in [
        ("esriinfo/item.pkinfo", PKINFO.as_bytes().to_vec()),
        ("p30/towns.geojson", point("A", 1.0, 2.0).into_bytes()),
        ("p30/nested.ppkx", chile()),
    ] {
        w.push_archive_entry(ArchiveEntry::new_file(name), Some(std::io::Cursor::new(bytes))).unwrap();
    }
    std::fs::write(&path, w.finish().unwrap().into_inner()).unwrap();
    let mut s = session(&dir);
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path.display().to_string(), "layers": ["p30/towns.geojson", "p30/nested.ppkx"]})).unwrap();
    assert_eq!(names(&s), ["towns"]);
    let inside = dir.0.join("Packages").join("Outer").join("p30").join("nested.ppkx");
    let notices = s.notices_since(mark);
    let said = notices.iter().find(|n| n.text.contains("p30/nested.ppkx wasn't added")).unwrap_or_else(|| panic!("{notices:?}"));
    assert!(said.text.contains("a package of its own") && said.text.contains(&inside.display().to_string()), "{}", said.text);
    assert_eq!(said.loss(), Some(LossCode::DroppedFeature));
    assert!(!dir.0.join("Packages/nested").exists());
}

/// Only a file with layers of its own takes a list: another is refused, not added whole,
/// and no read-ahead is started for it.
#[test]
fn layers_for_a_file_that_is_not_a_package_are_refused() {
    let dir = dir("package-layers-file");
    let file = dir.0.join("towns.geojson");
    std::fs::write(&file, point("A", 1.0, 2.0)).unwrap();
    let mut s = session(&dir);
    let p = json!({"path": file.display().to_string(), "layers": ["a"]});
    let ahead = crate::cmd::reads::read_ahead(&mut s, "layer.addData", &p).unwrap();
    assert!(!ahead.reads(), "a non-package file given \"layers\" must not start a read-ahead");
    let error = s.run("layer.addData", &p).unwrap_err();
    assert!(error.contains("for any other file, add each layer with \"layer\""), "{error}");
    assert!(s.map().layers.is_empty());
}

/// Recent records the last dataset actually added from a `"layers"` selection, not a trailing
/// missing name or a deduplicated trailing repeat.
#[test]
fn recent_records_the_last_dataset_actually_added() {
    let dir = dir("package-layers-recent");
    let path = three_datasets(&dir);
    let mut s = session(&dir);
    s.run("layer.addData", &json!({"path": path, "layers": ["p30/a.geojson", "p30/missing.geojson"]})).unwrap();
    assert_eq!(s.sources.recent.first().map(|r| &r.extra), Some(&json!({"layer": "p30/a.geojson"})));
    s.run("layer.addData", &json!({"path": path, "layers": ["p30/a.geojson", "p30/b.geojson", "p30/a.geojson"]})).unwrap();
    assert_eq!(s.sources.recent.first().map(|r| &r.extra), Some(&json!({"layer": "p30/b.geojson"})));
}

/// Cancelled at any look while a selection is added, nothing of it stays, and no Undo step.
#[test]
fn a_cancel_while_a_selection_is_added_adds_nothing() {
    use rustgis_analysis::control::Control;
    let dir = dir("package-layers-cancel");
    let path = three_datasets(&dir);
    let p = json!({"path": path, "layers": ["p30/a.geojson", "p30/b.geojson", "p30/c.geojson"]});
    for n in 1..=256 {
        let mut s = session(&dir);
        let control = Control::cancelled_at_look(n);
        let mut ran = None;
        let _ = rustgis_analysis::run_under("Add Data", &control, || {
            ran = Some(s.run("layer.addData", &p));
            Ok(())
        });
        if !control.is_cancelled() {
            assert_eq!(s.map().layers.len(), 3);
            return;
        }
        assert!(ran.is_some_and(|r| r.is_err_and(|e| e.contains("cancelled"))), "look {n}");
        assert!(s.map().layers.is_empty() && !s.can_undo(), "look {n}: {:?}", names(&s));
    }
    panic!("never ran to the end");
}
