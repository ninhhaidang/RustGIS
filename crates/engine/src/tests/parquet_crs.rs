//! `"crs"`: a GeoParquet read in the system the user gave, whatever the file declares.

use serde_json::json;

use crate::{Project, Session};

/// Two points, with `geo` metadata that names no system, so the file declares OGC:CRS84, and a
/// bbox covering, so it is read in place by its address.
fn geoparquet() -> Vec<u8> {
    super::parquet_columns::nested_geoparquet()
}

/// The system the session's layer read in place gives its features in.
fn streamed_epsg(s: &Session) -> u16 {
    let layer = s.map().layers.iter().find(|l| l.is_streamed()).unwrap();
    layer.source.as_ref().unwrap().coord_crs().epsg()
}

/// What a command said about the declared system it set aside.
fn said_set_aside(s: &Session, mark: u64) {
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(
        said.iter()
            .any(|t| t.contains("the file declares the coordinate system")
                && t.contains("EPSG:3857, given when it was added, is used instead")),
        "{said:?}"
    );
}

/// A folder of its own, removed when the test ends however it ends.
struct Dir(std::path::PathBuf);

impl Dir {
    fn new(what: &str) -> Dir {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("rustgis-parquet-crs-{what}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Linked, the layer keeps the system: the project names what it needs and reads the file in it
/// again when it opens. Copied, the coordinates are the layer's own and need nothing kept.
#[test]
fn a_linked_geoparquet_is_read_in_the_given_system_and_kept() {
    let dir = Dir::new("linked");
    let path = dir.0.join("points.parquet");
    std::fs::write(&path, geoparquet()).unwrap();
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path, "stream": true, "crs": "EPSG:3857"})).unwrap();
    said_set_aside(&s, mark);
    assert_eq!(streamed_epsg(&s), 3857);
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(saved["requires"].as_array().unwrap().contains(&json!(crate::project::PARQUET_CRS_OVERRIDE)), "{}", saved["requires"]);
    assert!(!saved["maps"][0]["layers"][0]["source"]["parquet_crs"].is_null(), "{saved}");
    let mut t = Session::new(Project::default());
    t.run("project.openText", &json!({"text": saved.to_string()})).unwrap();
    assert_eq!(streamed_epsg(&t), 3857);
    let mut c = Session::new(Project::default());
    let mark = c.notice_mark();
    c.run("layer.addData", &json!({"path": path, "stream": false, "crs": "EPSG:3857"})).unwrap();
    said_set_aside(&c, mark);
    assert_eq!(c.map().layers[0].dataset.coord_crs().epsg(), 3857);
    let saved = serde_json::to_value(&c.project).unwrap();
    assert!(
        !saved["requires"].as_array().is_some_and(|r| r.contains(&json!(crate::project::PARQUET_CRS_OVERRIDE))),
        "{}",
        saved["requires"]
    );
    // Without a system given, the file's own is used and nothing is said about it.
    let mut d = Session::new(Project::default());
    let mark = d.notice_mark();
    d.run("layer.addData", &json!({"path": path, "stream": true})).unwrap();
    assert!(!d.notices_since(mark).iter().any(|n| n.text.contains("is used instead")));
    assert_eq!(streamed_epsg(&d), 4326);
    // A `#` in a file's name is part of it, not an address's fragment.
    let odd = dir.0.join("points#2.parquet");
    std::fs::write(&odd, geoparquet()).unwrap();
    for stream in [true, false] {
        let mut e = Session::new(Project::default());
        let mark = e.notice_mark();
        e.run("layer.addData", &json!({"path": odd, "stream": stream, "crs": "EPSG:3857"})).unwrap();
        said_set_aside(&e, mark);
        let epsg = if stream { streamed_epsg(&e) } else { e.map().layers[0].dataset.coord_crs().epsg() };
        assert_eq!(epsg, 3857, "stream {stream}");
    }
}

/// By its web address, in place and by box, and from bytes read ahead, the given system is used.
#[test]
fn a_geoparquet_by_address_or_bytes_is_read_in_the_given_system() {
    let (base, _) = crate::tests::serve_ranges(geoparquet());
    let url = format!("{base}/points.parquet");
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    let r = s.run("layer.addUrl", &json!({"url": url, "crs": "EPSG:3857"})).unwrap();
    assert_eq!(r["inPlace"], json!(true), "{r}");
    said_set_aside(&s, mark);
    assert_eq!(streamed_epsg(&s), 3857);
    let saved = serde_json::to_value(&s.project).unwrap();
    let mut again: rustgis_map::source::SourceLayer = serde_json::from_value(saved["maps"][0]["layers"][0]["source"].clone()).unwrap();
    again.open().unwrap();
    // test-wait: the reopened source fetches its footer from the local range server off this thread.
    again.wait_open(std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(again.coord_crs().epsg(), 3857);
    // The box is in the system given, by range and when the file is downloaded whole: of the
    // points at (1, 2) and (3, 4), only the first is in it (both would be, read as degrees).
    let (whole, _) = crate::tests::serve_file(geoparquet(), false);
    for url in [url.clone(), format!("{whole}/points.parquet")] {
        let mut b = Session::new(Project::default());
        b.run("layer.addUrl", &json!({"url": url, "bbox": [0, 0, 2, 3], "crs": "EPSG:3857", "name": "box"})).unwrap();
        let ds = &b.map().layers[0].dataset;
        assert_eq!((ds.coord_crs().epsg(), ds.features.len()), (3857, 1), "{url}");
    }
    let mut m = Session::new(Project::default());
    let data = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, geoparquet());
    m.run("layer.addDataBytes", &json!({"fileName": "points.parquet", "data": data, "crs": "EPSG:3857"})).unwrap();
    assert_eq!(m.map().layers[0].dataset.coord_crs().epsg(), 3857);
}

/// Read ahead off the UI thread, the bytes are read in the given system too.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_geoparquet_read_ahead_is_read_in_the_given_system() {
    let bytes = std::sync::Arc::new(geoparquet());
    let p = json!({"stream": false, "crs": "EPSG:3857"});
    let (ds, _) = crate::cmd::layer::open_read("points.parquet", bytes, None, &p).unwrap().1.unwrap().unwrap();
    assert_eq!(ds.coord_crs().epsg(), 3857);
}

/// A Parquet table has no coordinates: a `"crs"` given it, even one that can't be read, is said
/// ignored and the table added, as before a GeoParquet took one. A GeoParquet refuses one that
/// can't be read.
#[test]
fn a_crs_given_a_parquet_table_is_ignored_and_one_unreadable_refused_for_a_geoparquet() {
    use rustgis_data::{Dataset, Feature, Field, FieldType, GeometryType, Value};
    let mut table = Dataset::new("t", GeometryType::None, vec![Field::new("n", FieldType::Integer)]);
    table.features.push_row(Feature { id: 1, geometry: None, attrs: vec![Value::Int(7)] });
    let encode = |bytes: Vec<u8>| base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes);
    let bytes = rustgis_data::source::parquet::write(&table).unwrap();
    let (base, _) = crate::tests::serve_ranges(bytes.clone());
    let table = encode(bytes);
    for crs in ["EPSG:3857", "not a system"] {
        // From bytes, and by its address (read by range).
        let url = format!("{base}/t.parquet");
        for (id, params) in [
            ("layer.addDataBytes", json!({"fileName": "t.parquet", "data": table, "crs": crs})),
            ("layer.addUrl", json!({"url": url, "crs": crs})),
        ] {
            let mut s = Session::new(Project::default());
            let mark = s.notice_mark();
            s.run(id, &params).unwrap();
            assert!(s.notices_since(mark).iter().any(|n| n.text.contains("\"crs\" ignored")), "{id} {crs}");
        }
    }
    // A system bound by a grid shift says it isn't applied only of a file with coordinates.
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (bound, _, _) = crate::tests::nad27_bound_by_conus();
        for (name, data, said) in [("t.parquet", table.clone(), false), ("p.parquet", encode(geoparquet()), true)] {
            let mut s = Session::new(Project::default());
            let mark = s.notice_mark();
            s.run("layer.addDataBytes", &json!({"fileName": name, "data": data, "crs": bound})).unwrap();
            assert_eq!(s.notices_since(mark).iter().any(|n| n.text.contains("isn't applied")), said, "{name}");
        }
    }
    let (base, _) = crate::tests::serve_ranges(geoparquet());
    let url = format!("{base}/p.parquet");
    for (id, params) in [
        ("layer.addDataBytes", json!({"fileName": "p.parquet", "data": encode(geoparquet()), "crs": "not a system"})),
        ("layer.addUrl", json!({"url": url, "crs": "not a system"})),
    ] {
        let mut s = Session::new(Project::default());
        let e = s.run(id, &params);
        assert!(e.is_err() && s.map().layers.is_empty(), "{id}: {e:?}");
    }
}
