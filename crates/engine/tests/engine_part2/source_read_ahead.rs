//! Opening source files before their results land in a session.

#[cfg(not(target_arch = "wasm32"))]
use crate::common::layer_fixtures::las_bytes;
use crate::common::{new_session, world};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// Load All fills the layer there is, so it leaves a mixed collection out, and says so once, where
/// a copy splits it into layers (#4971).
#[test]
fn load_all_keeps_a_mixed_collection_out_where_a_copy_splits_it() {
    let path = std::env::temp_dir().join(format!("rustgis-4971-{}.geojson", std::process::id()));
    let point = json!({"type": "Point", "coordinates": [1.0, 2.0]});
    let line = json!({"type": "LineString", "coordinates": [[0.0, 0.0], [1.0, 1.0]]});
    let feature = |g: Value| json!({"type": "Feature", "properties": {"n": 1}, "geometry": g});
    let mixed = json!({"type": "GeometryCollection", "geometries": [point.clone(), line]});
    let file = json!({"type": "FeatureCollection", "features": [feature(point), feature(mixed)]});
    std::fs::write(&path, file.to_string()).unwrap();
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path, "stream": true})).unwrap();
    assert!(s.map().layers[0].source.is_some());
    let mark = s.notice_mark();
    s.run("layer.loadAll", &json!({"layer": s.map().layers[0].id})).unwrap();
    assert_eq!((s.map().layers.len(), s.map().layers[0].dataset.features.len()), (1, 1));
    let left_out = s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedFeature)).count();
    assert_eq!(left_out, 1, "{:?}", s.notices_since(mark));
    s.run("layer.addData", &json!({"path": path, "stream": false})).unwrap();
    assert_eq!(s.map().layers.len(), 3);
    let _ = std::fs::remove_file(&path);
}

/// A virtual point cloud opened ahead whose tile changed before Add Data lands it is refused, not
/// opened again on the window thread; one unchanged is taken (#5004, #4998).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_point_cloud_opened_ahead_and_changed_since_is_refused() {
    use rustgis_analysis::control::Control;
    let dir = std::env::temp_dir().join(format!("rustgis-vpc-ahead-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.las"), las_bytes(&[(10.0, 50.5, 300.0, 2)])).unwrap();
    let tiles = json!({"type": "FeatureCollection", "features": [{"type": "Feature", "assets": {"data": {"href": "./a.las"}}}]});
    let list = dir.join("county.vpc");
    std::fs::write(&list, tiles.to_string()).unwrap();
    let p = json!({"path": list.display().to_string()});
    let mut s = new_session(Project::default());
    let read = rustgis_engine::cmd::reads::read_ahead(&mut s, "layer.addData", &p).unwrap().run(&Control::new()).unwrap();
    assert!(rustgis_engine::cmd::reads::read_land(&mut s, read).is_ok());
    let read = rustgis_engine::cmd::reads::read_ahead(&mut s, "layer.addData", &p).unwrap().run(&Control::new()).unwrap();
    // The tile, not the list, changes.
    std::fs::write(dir.join("a.las"), las_bytes(&[(10.0, 50.5, 300.0, 2), (10.1, 50.5, 310.0, 2)])).unwrap();
    let why = rustgis_engine::cmd::reads::read_land(&mut s, read).unwrap_err();
    assert!(why.contains("changed while it was being opened"), "{why}");

    let read = rustgis_engine::cmd::reads::read_ahead(&mut s, "layer.addData", &p).unwrap().run(&Control::new()).unwrap();
    // The list itself, as well as every tile it named, is part of the opening's stamp.
    std::fs::write(&list, "{}").unwrap();
    let why = rustgis_engine::cmd::reads::read_land(&mut s, read).unwrap_err();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(why.contains("changed while it was being opened"), "{why}");
}

/// A list that can't be read, opened ahead, gives its own error, not "changed while it was being
/// opened", which adding it again can't fix (#5300).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_point_cloud_that_cant_be_opened_ahead_gives_its_own_error() {
    use rustgis_analysis::control::Control;
    let dir = std::env::temp_dir().join(format!("rustgis-vpc-broken-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let list = dir.join("county.vpc");
    std::fs::write(&list, "{}").unwrap();
    let p = json!({"path": list.display().to_string()});
    let mut s = new_session(Project::default());
    let read = rustgis_engine::cmd::reads::read_ahead(&mut s, "layer.addData", &p).unwrap().run(&Control::new()).unwrap();
    let why = rustgis_engine::cmd::reads::read_land(&mut s, read).unwrap_err();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!why.contains("changed while it was being opened") && why.contains("county.vpc"), "{why}");
}

/// An uploaded GeoParquet keeps its own rows and no record, whatever `"path"` its parameters
/// carry: the path names no file of the upload's, so the file there is never read for it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_upload_with_a_path_keeps_its_own_rows() {
    use base64::Engine;
    let dir = std::env::temp_dir().join(format!("rustgis-engine-upload-path-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (on_disk, uploaded) = (dir.join("on-disk.parquet"), dir.join("uploaded.parquet"));
    let mut s = world();
    s.run("share.exportLayer", &json!({"layer": "Cities", "path": on_disk})).unwrap();
    let cities = s.map().layers.iter().find(|l| l.name == "Cities").unwrap().id;
    s.run("edit.setValue", &json!({"layer": cities, "row": 0, "field": "name", "value": "Uploaded"})).unwrap();
    s.run("share.exportLayer", &json!({"layer": "Cities", "path": uploaded})).unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(std::fs::read(&uploaded).unwrap());
    let p = json!({"fileName": "uploaded.parquet", "data": data, "stream": false, "path": on_disk});
    let id = s.run("layer.addDataBytes", &p).unwrap()["layer"].as_u64().unwrap() as u32;
    let layer = s.map().layer(id).unwrap();
    assert!(layer.synced.is_none());
    let name = layer.dataset.fields.iter().position(|f| f.name == "name").unwrap();
    assert_eq!(layer.dataset.value(0, name), rustgis_data::ValueRef::Text("Uploaded"));
    // Its state says it has no record, without a reason that is only true of a file's copy.
    let e = s.run("source.syncState", &json!({"layer": id})).unwrap_err().to_string();
    assert!(e.contains("keeps no record of the file it was read from, so it can't be published back"), "{e}");
    assert!(!e.contains("chosen columns"), "{e}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A layer with no record of its file, whose source a project from elsewhere names as a network
/// share, has that path never looked at: Source File State and Publish to Source say it has no
/// record, not how large the file is. (On this computer two leading slashes name a local folder,
/// so the file's size would be found, and said, were the path looked at.)
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_source_on_a_network_share_isnt_looked_at_to_explain_a_refusal() {
    let dir = std::env::temp_dir().join(format!("rustgis-engine-share-source-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("roads.geojson");
    std::fs::write(&file, format!(r#"{{"type":"FeatureCollection","features":[],"pad":"{}"}}"#, " ".repeat(4096))).unwrap();
    let local = file.display().to_string();
    let share = format!("/{local}");
    let mut s = world();
    for (path, past) in [(&local, true), (&share, false)] {
        s.map_mut().layers[0].dataset.source = Some(path.clone());
        s.map_mut().layers[0].synced = None;
        let id = s.map().layers[0].id;
        for command in ["source.syncState", "source.publish"] {
            let e = rustgis_data::io::with_max_bytes(1024, || s.run(command, &json!({"layer": id}))).unwrap_err().to_string();
            assert_eq!(e.contains("past the 0 MiB Publish to Source reads"), past, "{command} {path}: {e}");
            if !past {
                assert!(e.contains("has no record of its file as it was read"), "{command} {path}: {e}");
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A layer copied from a GeoParquet publishes its edits to the file: the file then holds them and
/// the layer reads `inSync`; one read in place has no record to publish with.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_layer_copied_from_a_geoparquet_publishes_its_edits_to_it() {
    let dir = std::env::temp_dir().join(format!("rustgis-engine-publish-parquet-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("towns.parquet");
    let mut s = world();
    s.run("share.exportLayer", &json!({"layer": "Cities", "path": path})).unwrap();
    let id = s.run("layer.addData", &json!({"path": path, "name": "towns", "stream": false})).unwrap()["layer"].as_u64().unwrap();
    let state = |s: &mut Session| s.run("source.syncState", &json!({"layer": id})).unwrap()["state"].clone();
    assert_eq!(state(&mut s), "inSync");
    s.run("edit.setValue", &json!({"layer": id, "row": 0, "field": "name", "value": "Renamed"})).unwrap();
    assert_eq!(state(&mut s), "edited");
    let out = s.run("source.publish", &json!({"layer": id})).unwrap();
    assert_eq!(out["published"], true);
    assert_eq!(state(&mut s), "inSync");
    let (read, _) = rustgis_data::io::read_path(&path).unwrap();
    let name = read.fields.iter().position(|f| f.name == "name").unwrap();
    assert_eq!(read.value(0, name), rustgis_data::ValueRef::Text("Renamed"));
    let linked = s.run("layer.addData", &json!({"path": path, "name": "linked", "stream": true})).unwrap()["layer"].as_u64().unwrap();
    assert!(s.run("source.publish", &json!({"layer": linked})).is_err());
    // A Parquet table has no GeoParquet to publish to: it is a standalone table, which holds no
    // record, and no layer takes one for it.
    let mut table = rustgis_data::Dataset::new(
        "t",
        rustgis_data::GeometryType::None,
        vec![rustgis_data::Field::new("n", rustgis_data::FieldType::Integer)],
    );
    table.features.push_row(rustgis_data::Feature::new(1, None, vec![rustgis_data::Value::Int(7)]));
    let table_path = dir.join("table.parquet");
    std::fs::write(&table_path, rustgis_data::source::parquet::write(&table).unwrap()).unwrap();
    let out = s.run("layer.addData", &json!({"path": table_path, "name": "table", "stream": false})).unwrap();
    assert!(s.project.tables.iter().any(|t| t.dataset.name == "table"), "{out}");
    assert!(s.project.maps.iter().flat_map(|m| &m.layers).all(|l| l.name != "table"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Column inspection rejects the same invalid gzip encoding as import, on disk and upload.
#[test]
fn gzip_columns_require_utf8() {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD.decode("H4sIAAAAAAAC/8tM0clLzE3lctRJTkx7yQUACDIXQA8AAAA=").unwrap();
    let p = json!({});
    assert!(rustgis_engine::cmd::layer::columns_of("latin.csv.gz", &bytes, &p).unwrap_err().contains("UTF-8"));
    let path = std::env::temp_dir().join(format!("rustgis-latin-columns-{}.csv.gz", std::process::id()));
    std::fs::write(&path, &bytes).unwrap();
    assert!(rustgis_engine::cmd::layer::columns_in_file(path.to_str().unwrap(), &p).unwrap_err().contains("UTF-8"));
    assert!(rustgis_data::io::read_bytes("latin.csv.gz", &bytes).is_err());
    std::fs::remove_file(path).unwrap();
    // The documented fallback still accepts the decompressed Windows-1252 text.
    assert!(rustgis_engine::cmd::layer::columns_of("latin.txt", b"id,name\nA,caf\xe9\n", &p).is_ok());
}
