//! The read routes for one file agree: the same layers and rows, and the same loss codes, on
//! every route.
//!
//! A format can reach RustGIS several ways: by path (`layer.addData`), linked in place
//! (`"stream": true`, then Load All), as bytes (`layer.addDataBytes`, the browser), as text
//! (`layer.addDataText`), as a finished download (`layer.addDownload`) and inside a zip. Each
//! file of the reading-loss corpus (`never_silent_reading.rs`), clean and lossy, is read every
//! way it can travel and compared with the read by path:
//! - the layers' and tables' names, fields, rows and coordinate systems;
//! - the loss codes the notices carry, and whether anything is said at all (wording may differ);
//! - a refusal: a route that refuses what the path reads, or reads what it refuses, differs.
//!
//! A linked layer's codes are the ones linking it says; Load All may repeat them but says no
//! new one, except a loss that only the rows show, as linking reads none ([`ROWS_ONLY`]).
//!
//! Every file is read by path and linked in place. Files with others beside them (a
//! Shapefile's parts) and folders (FileGDB) aren't read as bytes, text or a download, and folders
//! aren't zipped; text is read only when it is UTF-8. GDAL and DuckDB are not routes
//! here yet.
//!
//! A route that refuses a file the path reads, on purpose, is listed in [`REFUSED`]; any other
//! difference still fails, and a listed route that starts reading the file fails until its entry
//! is removed, so the list only shrinks.
use super::never_silent_reading::cases;
use base64::Engine;
use rustgis_engine::data::loss::LossCode;
use rustgis_engine::{Project, Session};
use serde_json::json;
use std::collections::HashSet;

/// The ways a file can travel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Route {
    Path,
    Stream,
    Bytes,
    Text,
    Download,
    Zip,
}

/// Routes that refuse a corpus file its path reads, saying why: the file and the route.
const REFUSED: &[(&str, Route)] = &[
    // A zip's `.pbf` members aren't read: one can't be told from a vector tile by its name.
    ("a.feature.pbf", Route::Zip),
];

/// Losses that linking a file can't say, as only its rows show them and linking reads none: Load
/// All says them. By case, with the code; one that linking starts to say fails until its entry is
/// removed.
const ROWS_ONLY: &[(&str, LossCode)] = &[("GeoParquet: an infinite height", LossCode::DroppedZm)];

/// What one read gave: each layer and table as text, the loss codes said, and whether
/// anything was said.
#[derive(Debug, PartialEq)]
struct Read {
    layers: Vec<String>,
    codes: HashSet<LossCode>,
    said: bool,
    /// The codes Load All said that linking didn't.
    late: Vec<LossCode>,
}

/// Reads `content` named `file` (with `beside` next to it) by `route` in a fresh session, in
/// `dir`; `None` when the file can't travel that way.
fn read(dir: &std::path::Path, route: Route, file: &str, content: &[u8], beside: &[(&str, Vec<u8>)]) -> Option<Result<Read, String>> {
    let alone = beside.is_empty() && !file.ends_with(".gdb");
    let travels = match route {
        Route::Path | Route::Stream => true,
        Route::Bytes | Route::Download => alone,
        Route::Text => alone && std::str::from_utf8(content).is_ok(),
        Route::Zip => !file.ends_with(".gdb") && !file.ends_with(".zip"),
    };
    if !travels {
        return None;
    }
    let _ = std::fs::remove_dir_all(dir);
    // Preparing the files can't fail quietly: that would skip the comparison.
    std::fs::create_dir_all(dir).unwrap_or_else(|e| unprepared(file, route, &e));
    let path = dir.join(file);
    if file.ends_with(".gdb") {
        // The corpus stores a FileGDB folder zipped; RustGIS opens the folder.
        std::fs::create_dir_all(&path).unwrap_or_else(|e| unprepared(file, route, &e));
        for (name, bytes) in rustgis_engine::data::zip::read(content).unwrap_or_else(|e| unprepared(file, route, &e)) {
            std::fs::write(path.join(name), bytes).unwrap_or_else(|e| unprepared(file, route, &e));
        }
    } else {
        std::fs::write(&path, content).unwrap_or_else(|e| unprepared(file, route, &e));
    }
    for (name, bytes) in beside {
        std::fs::write(dir.join(name), bytes).unwrap_or_else(|e| unprepared(file, route, &e));
    }
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    let ran = match route {
        Route::Path => s.run("layer.addData", &json!({"path": path})),
        Route::Stream => s.run("layer.addData", &json!({"path": path, "stream": true})),
        Route::Bytes => {
            s.run("layer.addDataBytes", &json!({"fileName": file, "data": base64::engine::general_purpose::STANDARD.encode(content)}))
        }
        Route::Text => s.run(
            "layer.addDataText",
            &json!({"fileName": file, "text": std::str::from_utf8(content).unwrap_or_else(|e| unprepared(file, route, &e))}),
        ),
        Route::Download => {
            let id = s.download_started();
            s.download_landed(id, content.to_vec());
            s.run("layer.addDownload", &json!({"id": id, "url": format!("https://example.org/{file}")}))
        }
        Route::Zip => {
            let mut entries = vec![(file.to_string(), content.to_vec())];
            entries.extend(beside.iter().map(|(n, b)| (n.to_string(), b.clone())));
            let zip = dir.join("routes.zip");
            let bytes = rustgis_engine::data::zip::write(&entries).unwrap_or_else(|e| unprepared(file, route, &e));
            std::fs::write(&zip, bytes).unwrap_or_else(|e| unprepared(file, route, &e));
            s.run("layer.addData", &json!({"path": zip}))
        }
    };
    if let Err(e) = ran {
        return Some(Err(e));
    }
    let notices = s.notices_since(mark);
    // Linking in place says so, and so do a small zip read whole instead and standalone tables
    // always copied into the project; that is the route, not the file.
    let notices: Vec<_> = notices
        .iter()
        .filter(|n| {
            route != Route::Stream
                || !(n.text.contains("read in place a view at a time")
                    || n.text.contains("read whole, not linked")
                    || n.text.contains("always copied into the project"))
        })
        .collect();
    let codes: HashSet<LossCode> = notices.iter().filter_map(|n| n.loss()).collect();
    let said = !notices.is_empty();
    // A linked layer's rows come with Load All, which says no loss linking didn't but those listed.
    let mut late = Vec::new();
    let linked: Vec<u32> = s.map().layers.iter().filter(|l| l.is_streamed()).map(|l| l.id).collect();
    for id in linked {
        let mark = s.notice_mark();
        if let Err(e) = s.run("layer.loadAll", &json!({"layer": id})) {
            return Some(Err(format!("Load All: {e}")));
        }
        late.extend(s.notices_since(mark).iter().filter_map(|n| n.loss()).filter(|c| !codes.contains(c)));
    }
    let mut layers: Vec<String> = s
        .map()
        .layers
        .iter()
        .map(|l| format!("{} {:?} {:?} {:?}", l.dataset.name, l.dataset.fields, l.dataset.features, l.dataset.held_in))
        .collect();
    layers.extend(s.project.tables.iter().map(|t| format!("table {} {:?} {:?}", t.dataset.name, t.dataset.fields, t.dataset.features)));
    Some(Ok(Read { layers, codes, said, late }))
}

/// Fails the test on a file that couldn't be prepared for `route`.
fn unprepared(file: &str, route: Route, e: &dyn std::fmt::Display) -> ! {
    panic!("preparing {file} for {route:?}: {e}")
}

/// `read` with what Load All alone said counted as said, where [`ROWS_ONLY`] lists it for `case`
/// (kept in `shown`); anything else it said is a failure.
fn with_rows_losses(read: Result<Read, String>, case: &'static str, shown: &mut HashSet<(&'static str, LossCode)>) -> Result<Read, String> {
    let mut read = read?;
    let (listed, more): (Vec<_>, Vec<_>) = std::mem::take(&mut read.late).into_iter().partition(|c| ROWS_ONLY.contains(&(case, *c)));
    if !more.is_empty() {
        return Err(format!("Load All said {more:?}, which linking didn't"));
    }
    read.said |= !listed.is_empty();
    read.codes.extend(&listed);
    shown.extend(listed.into_iter().map(|c| (case, c)));
    Ok(read)
}

/// Whether a refusal is a crash `Session::run` caught, which is a bug on any route.
fn crashed(read: &Result<Read, String>) -> bool {
    read.as_ref().err().is_some_and(|e| crash_text(e))
}

/// Whether an error says the reader failed or stopped unexpectedly: a bug, never a refusal.
pub(super) fn crash_text(e: &str) -> bool {
    e.contains("failed unexpectedly") || e.contains("stopped unexpectedly")
}

/// What differs between the path's read and another route's, or `None` when they agree.
fn difference(path: &Result<Read, String>, other: &Result<Read, String>) -> Option<String> {
    match (path, other) {
        _ if crashed(path) || crashed(other) => Some(format!("crashed: by path {path:?}; here {other:?}")),
        (Err(_), Err(_)) => None,
        (Ok(_), Err(e)) => Some(format!("refused what the path reads: {e}")),
        (Err(e), Ok(_)) => Some(format!("read what the path refuses ({e})")),
        (Ok(a), Ok(b)) if a == b => None,
        (Ok(a), Ok(b)) => {
            let only = |p: &[String], q: &[String]| p.iter().filter(|l| !q.contains(l)).cloned().collect::<Vec<_>>();
            let mut out = Vec::new();
            if a.layers != b.layers {
                out.push(format!("layers by path only {:?}; here only {:?}", only(&a.layers, &b.layers), only(&b.layers, &a.layers)));
            }
            if a.codes != b.codes {
                out.push(format!("codes by path {:?}; here {:?}", a.codes, b.codes));
            }
            if a.said != b.said {
                let says = |said: bool| if said { "says something" } else { "says nothing" };
                out.push(format!("the path {}; this route {}", says(a.said), says(b.said)));
            }
            Some(out.join("; "))
        }
    }
}

/// Whether `other` is a refusal, not a crash, of what the path reads.
fn refuses(path: &Result<Read, String>, other: &Result<Read, String>) -> bool {
    // A crash `Session::run` caught is a bug, never the refusal listed.
    path.is_ok() && other.is_err() && !crashed(other)
}

/// Reads every corpus file by `route` and by path, and fails on a difference [`REFUSED`] and
/// [`ROWS_ONLY`] don't list, or an entry for `route` that no longer differs.
fn route_reads_as_the_path_does(route: Route) {
    let root = std::env::temp_dir().join(format!("rustgis-read-routes-{route:?}-{}", std::process::id()));
    let dir = root.join("case");
    let mut failures = Vec::new();
    let mut differing = HashSet::new();
    let mut shown = HashSet::new();
    let mut compared = 0;
    for c in cases(&root.join("fixtures")) {
        for (kind, content, beside) in [("clean", &c.clean, &c.beside[0]), ("lossy", &c.lossy, &c.beside[1])] {
            let Some(other) = read(&dir, route, c.file, content, beside) else { continue };
            let other = with_rows_losses(other, c.name, &mut shown);
            let Some(by_path) = read(&dir, Route::Path, c.file, content, beside) else { continue };
            compared += 1;
            let Some(what) = difference(&by_path, &other) else { continue };
            if REFUSED.contains(&(c.file, route)) && refuses(&by_path, &other) {
                differing.insert(c.file);
            } else {
                failures.push(format!("{} [{}, {kind}]: {what}", c.name, c.file));
            }
        }
    }
    let _ = std::fs::remove_dir_all(&root);
    for &(file, r) in REFUSED {
        if r == route && !differing.contains(file) {
            failures.push(format!("{file} now reads as its path does: remove it from REFUSED"));
        }
    }
    for entry in ROWS_ONLY {
        if route == Route::Stream && !shown.contains(entry) {
            failures.push(format!("{entry:?} isn't said by Load All alone any more: remove it from ROWS_ONLY"));
        }
    }
    assert!(compared > 0, "no file travels by {route:?}");
    assert!(failures.is_empty(), "{} of {compared} reads by {route:?} differ from the path's:\n{}", failures.len(), failures.join("\n"));
}

/// Linked in place (`"stream": true`), then Load All.
#[test]
fn a_linked_file_reads_as_its_path_does() {
    route_reads_as_the_path_does(Route::Stream);
}

/// `layer.addDataBytes`, as the browser reads a file.
#[test]
fn bytes_read_as_their_path_does() {
    route_reads_as_the_path_does(Route::Bytes);
}

/// `layer.addDataText`, for files that are UTF-8.
#[test]
fn text_reads_as_its_path_does() {
    route_reads_as_the_path_does(Route::Text);
}

/// `layer.addDownload` of a download that landed.
#[test]
fn a_download_reads_as_its_path_does() {
    route_reads_as_the_path_does(Route::Download);
}

/// `layer.addData` of a zip holding the file and those beside it.
#[test]
fn a_zipped_file_reads_as_its_path_does() {
    route_reads_as_the_path_does(Route::Zip);
}

/// What a zip says of itself (its KML's overlays not drawn, here) sits on its first layer; picking
/// another layer with `layer` still says it.
#[test]
fn a_zips_own_notices_reach_the_layer_picked() {
    let dir = std::env::temp_dir().join(format!("rustgis-read-routes-picked-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let kml = br##"<?xml version="1.0"?><kml xmlns="http://www.opengis.net/kml/2.2"><Document><Placemark><Point><coordinates>1,2</coordinates></Point></Placemark><GroundOverlay><name>o</name><Icon><href>p.png</href></Icon><LatLonBox><north>1</north><south>0</south><east>1</east><west>0</west></LatLonBox></GroundOverlay></Document></kml>"##;
    // Its first layer from another member, then from the same member as the layer picked.
    let two = br##"<?xml version="1.0"?><kml xmlns="http://www.opengis.net/kml/2.2"><Document><Placemark><Point><coordinates>1,2</coordinates></Point></Placemark><Placemark><LineString><coordinates>0,0 1,1</coordinates></LineString></Placemark><GroundOverlay><name>o</name><Icon><href>p.png</href></Icon><LatLonBox><north>1</north><south>0</south><east>1</east><west>0</west></LatLonBox></GroundOverlay></Document></kml>"##;
    let cases: [(&[(&str, &[u8])], &str, &str); 3] = [
        (&[("a.csv", b"id,x,y\n1,1,2\n"), ("b.kml", kml)], "b", "b.kml (1)"),
        (&[("a.kml", two)], "lines", "a.kml (1)"),
        (&[("a.kml", two)], "points", "a.kml (1)"),
    ];
    for (i, (members, pick, named)) in cases.into_iter().enumerate() {
        let entries: Vec<(String, Vec<u8>)> = members.iter().map(|(n, b)| (n.to_string(), b.to_vec())).collect();
        let path = dir.join(format!("trip{i}.zip"));
        std::fs::write(&path, rustgis_engine::data::zip::write(&entries).unwrap()).unwrap();
        for layer in [None, Some(pick)] {
            let mut s = Session::new(Project::default());
            let mark = s.notice_mark();
            let mut p = json!({"path": path});
            if let Some(l) = layer {
                p["layer"] = json!(l);
            }
            s.run("layer.addData", &p).unwrap();
            let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
            // Said once, whichever layer is picked.
            let overlays: Vec<&String> = said.iter().filter(|n| n.contains("1 ground overlay (picture) isn't drawn")).collect();
            assert!(overlays.len() == 1 && overlays[0].contains(named), "{i} {layer:?}: {said:?}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The losses a file's layers had and the file's own, as [`a_layer_picked_says_its_own_losses`]
/// expects them: the layer picked (`None` for all) and what is said, each in part.
type SaidByPick = [(Option<&'static str>, &'static [&'static str])];

/// A layer picked from a GPX, KML or GeoRSS file says what it lost itself and what the file lost
/// that no layer holds, and nothing the other layers lost: by its path, in a zip, as bytes and
/// as text (#5639). All the layers together say what they always did.
#[test]
fn a_layer_picked_says_its_own_losses() {
    let gpx = r#"<gpx><wpt lat="1" lon="2"><link href="x"/></wpt><wpt lat="x" lon="2"/>
<rte><hdop>1</hdop><rtept lat="1" lon="2"/><rtept lat="3" lon="4"/><rtept lat="bad" lon="4"/></rte>
<trk><src>gps</src><trkseg><trkpt lat="1" lon="2"><extensions><hr>90</hr></extensions></trkpt><trkpt lat="3" lon="4"/></trkseg><trkseg><trkpt lat="5" lon="6"/></trkseg></trk></gpx>"#;
    let kml = r#"<kml><Document><Placemark><TimeStamp><when>2026</when></TimeStamp><Point><coordinates>1,2 3,4</coordinates></Point></Placemark>
<Placemark><MultiGeometry><LineString><coordinates>0,0 1,1</coordinates></LineString><LineString><coordinates>5,5</coordinates></LineString></MultiGeometry><Snippet>s</Snippet></Placemark>
<Placemark><Polygon><outerBoundaryIs><LinearRing><coordinates>0,0 1,0</coordinates></LinearRing></outerBoundaryIs></Polygon></Placemark>
<NetworkLink><Link><href>more.kml</href></Link></NetworkLink></Document></kml>"#;
    let rss = r#"<rss xmlns:georss="http://www.georss.org/georss"><channel>
<item><title>a</title><georss:point>1 2</georss:point><georss:elev>9</georss:elev></item>
<item><title>b</title><georss:line>1 2 3 4</georss:line><georss:radius>5</georss:radius></item>
<item><title>c</title><georss:line>1 2</georss:line></item>
<item><title>d</title></item></channel></rss>"#;
    let cases: [(&str, &str, &SaidByPick); 3] = [
        (
            "a.gpx",
            gpx,
            &[
                (
                    None,
                    &[
                        "1 GPX track segment",
                        "1 GPX route point",
                        "left out: hdop on 1 route, src on 1 track, extensions on 1 track point, link on 1 waypoint",
                        "1 point, route or track without",
                    ],
                ),
                (Some("waypoints"), &["left out: link on 1 waypoint", "1 point, route or track without"]),
                (Some("routes"), &["1 GPX route point", "left out: hdop on 1 route"]),
                (Some("tracks"), &["1 GPX track segment", "left out: src on 1 track"]),
                (Some("a track points"), &["left out: extensions on 1 track point"]),
            ],
        ),
        (
            "a.kml",
            kml,
            &[
                (
                    None,
                    &[
                        "1 KML line part",
                        "1 excess KML Point coordinate tuple",
                        "left out: Snippet on 1 placemark, TimeStamp on 1 placemark",
                        "1 link to another KML file",
                        "1 placemarks without a geometry",
                    ],
                ),
                (
                    Some("points"),
                    &[
                        "1 excess KML Point coordinate tuple",
                        "left out: TimeStamp on 1 placemark",
                        "1 link to another KML file",
                        // The polygon left out is in no layer: the file gives none of polygons.
                        "1 placemarks without a geometry",
                    ],
                ),
                (
                    Some("lines"),
                    &[
                        "1 KML line part",
                        "left out: Snippet on 1 placemark",
                        "1 link to another KML file",
                        "1 placemarks without a geometry",
                    ],
                ),
            ],
        ),
        (
            "a.georss",
            rss,
            &[
                (None, &["1 items had places", "1 items have no place", "left out: elev on 1 item, radius on 1 item"]),
                (Some("points"), &["1 items have no place", "left out: elev on 1 item"]),
                (Some("lines"), &["1 items had places", "1 items have no place", "left out: radius on 1 item"]),
            ],
        ),
    ];
    let dir = std::env::temp_dir().join(format!("rustgis-read-routes-own-losses-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (file, text, picks) in cases {
        let path = dir.join(file);
        std::fs::write(&path, text).unwrap();
        let zip = dir.join(format!("{file}.zip"));
        std::fs::write(&zip, rustgis_engine::data::zip::write(&[(file.to_string(), text.as_bytes().to_vec())]).unwrap()).unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(text);
        for (pick, want) in picks {
            for (command, mut p) in [
                ("layer.addData", json!({"path": path})),
                ("layer.addData", json!({"path": zip})),
                ("layer.addDataBytes", json!({"fileName": file, "data": data})),
                ("layer.addDataText", json!({"fileName": file, "text": text})),
            ] {
                if let Some(l) = pick {
                    p["layer"] = json!(l);
                }
                let mut s = Session::new(Project::default());
                let mark = s.notice_mark();
                s.run(command, &p).unwrap();
                let said: Vec<String> = s.notices_since(mark).iter().filter(|n| n.loss().is_some()).map(|n| n.text.clone()).collect();
                // A list of details is compared to its end, as it may not go on with another layer's,
                // and any other notice from its start, where its count is.
                let says = |n: &str, w: &str| {
                    if w.starts_with("left out: ") { n.ends_with(w) } else { n.strip_prefix("a: ").unwrap_or(n).starts_with(w) }
                };
                let as_wanted = said.len() == want.len() && want.iter().all(|w| said.iter().any(|n| says(n, w)));
                assert!(as_wanted, "{command} {} {pick:?}: {said:#?}", p["path"]);
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A KML added with `layer` leaves its ground overlays out, and says how many.
#[test]
fn a_kml_layer_picked_says_the_overlays_left_out() {
    let dir = std::env::temp_dir().join(format!("rustgis-read-routes-overlays-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let kml = br##"<?xml version="1.0"?><kml xmlns="http://www.opengis.net/kml/2.2"><Document><Placemark><Point><coordinates>1,2</coordinates></Point></Placemark><GroundOverlay><name>o</name><Icon><href>p.png</href></Icon><LatLonBox><north>1</north><south>0</south><east>1</east><west>0</west></LatLonBox></GroundOverlay></Document></kml>"##;
    let path = dir.join("trip.kml");
    std::fs::write(&path, kml).unwrap();
    for picked in [false, true] {
        let mut s = Session::new(Project::default());
        let mark = s.notice_mark();
        let p = if picked { json!({"path": path, "layer": "trip"}) } else { json!({"path": path}) };
        s.run("layer.addData", &p).unwrap();
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        let left_out = said.iter().filter(|n| n.contains("1 ground overlay (picture) isn't added with a layer picked")).count();
        assert_eq!(left_out, usize::from(picked), "picked {picked}: {said:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
