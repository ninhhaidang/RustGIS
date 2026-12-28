//! A GeoParquet of several geometry columns: each a layer of its own, as `info.fileLayers` lists
//! them and `"layer"` picks one.

use serde_json::json;
use std::borrow::Cow;

use crate::{Project, Session};

/// [`buildings`], with its main column `geometry` in a GeoArrow encoding (a struct of coordinates),
/// which isn't read.
fn geoarrow_buildings() -> Vec<u8> {
    let columns = json!({"geometry": {"encoding": "point", "geometry_types": ["Point"]}, "centroid": {"encoding": "WKB", "geometry_types": ["Point"]}});
    buildings_with(false, columns)
}

/// Two buildings, each with its outline's point (`geometry`, the main column) and a `centroid`
/// elsewhere, both declared in the `geo` metadata, and a number `n`. With `one`, the centroid
/// column is left out.
pub(super) fn buildings(one: bool) -> Vec<u8> {
    let column = json!({"encoding": "WKB", "geometry_types": ["Point"]});
    buildings_with(one, if one { json!({"geometry": column}) } else { json!({"geometry": column, "centroid": column}) })
}

/// [`buildings`], its `geo` metadata declaring `columns`.
fn buildings_with(one: bool, columns: serde_json::Value) -> Vec<u8> {
    written(one, "geometry", columns)
}

/// [`buildings`] of both columns, declared as `columns`, `primary` the main one.
fn buildings_of(primary: &str, columns: serde_json::Value) -> Vec<u8> {
    written(false, primary, columns)
}

fn written(one: bool, primary: &str, columns: serde_json::Value) -> Vec<u8> {
    use parquet::data_type::{ByteArray, ByteArrayType, Int32Type};
    let geoarrow = columns["geometry"]["encoding"] == "point";
    let message = if one {
        "message schema { required binary geometry; optional int32 n; }"
    } else if geoarrow {
        "message schema { required group geometry { required double x; required double y; } required binary centroid; optional int32 n; }"
    } else {
        "message schema { required binary geometry; required binary centroid; optional int32 n; }"
    };
    let schema = std::sync::Arc::new(parquet::schema::parser::parse_message_type(message).unwrap());
    let geo = json!({"version": "1.1.0", "primary_column": primary, "columns": columns}).to_string();
    let props = parquet::file::properties::WriterProperties::builder()
        .set_key_value_metadata(Some(vec![parquet::file::metadata::KeyValue::new("geo".to_string(), geo)]))
        .build();
    let mut out = Vec::new();
    let mut w = parquet::file::writer::SerializedFileWriter::new(&mut out, schema, std::sync::Arc::new(props)).unwrap();
    let mut rg = w.next_row_group().unwrap();
    let wkb = |(x, y): (f64, f64)| {
        let mut b = vec![1_u8, 1, 0, 0, 0];
        b.extend(x.to_le_bytes());
        b.extend(y.to_le_bytes());
        ByteArray::from(b)
    };
    let mut points = vec![[(1.0, 2.0), (3.0, 4.0)]];
    if geoarrow {
        points.clear();
        for values in [[1.0, 3.0], [2.0, 4.0]] {
            let mut col = rg.next_column().unwrap().unwrap();
            col.typed::<parquet::data_type::DoubleType>().write_batch(&values, None, None).unwrap();
            col.close().unwrap();
        }
    }
    if !one {
        points.push([(10.0, 20.0), (30.0, 40.0)]);
    }
    for p in points {
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<ByteArrayType>().write_batch(&p.map(wkb), None, None).unwrap();
        col.close().unwrap();
    }
    let mut col = rg.next_column().unwrap().unwrap();
    col.typed::<Int32Type>().write_batch(&[7, 8], Some(&[1, 1]), None).unwrap();
    col.close().unwrap();
    rg.close().unwrap();
    w.close().unwrap();
    out
}

/// The first feature's point of a layer's features.
fn first_point(ds: &rustgis_data::Dataset) -> (f64, f64) {
    match ds.features.row(0).and_then(|f| f.geometry().map(Cow::into_owned)) {
        Some(rustgis_data::Geometry::Point(c)) => (c.x, c.y),
        other => panic!("{other:?}"),
    }
}

/// Listed one layer for each geometry column; each added by name, linked or copied, read from its
/// column with the other left out and said; a linked one reopens at the same column.
#[test]
fn each_geometry_column_of_a_geoparquet_is_a_layer() {
    let dir = std::env::temp_dir().join(format!("rustgis-parquet-geometries-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("buildings.parquet");
    std::fs::write(&path, buildings(false)).unwrap();
    let mut s = Session::new(Project::default());
    let listed = s.run("info.fileLayers", &json!({"path": path})).unwrap();
    assert_eq!(listed["layers"], json!(["geometry", "centroid"]), "{listed}");
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path, "layer": "centroid", "stream": true})).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("geometry (geometry)")), "{said:?}");
    let layer = s.map().layers.iter().find(|l| l.is_streamed()).unwrap();
    assert_eq!(layer.name, "buildings (centroid)");
    assert_eq!(first_point(&layer.load_all().unwrap()), (10.0, 20.0));
    let saved = serde_json::to_value(&s.project).unwrap();
    assert_eq!(saved["requires"], json!([crate::project::PARQUET_GEOMETRY_COLUMN]));
    assert_eq!(saved["maps"][0]["layers"][0]["source"]["table"], json!("centroid"));
    let mut t = Session::new(Project::default());
    t.run("project.openText", &json!({"text": saved.to_string()})).unwrap();
    assert_eq!(first_point(&t.map().layers.iter().find(|l| l.is_streamed()).unwrap().load_all().unwrap()), (10.0, 20.0));
    // Linking the main column explicitly names the layer after the column, but does not require
    // `parquet-geometry-column` because an older reader opens the main column identically.
    let mut m = Session::new(Project::default());
    m.run("layer.addData", &json!({"path": path, "layer": "geometry", "stream": true})).unwrap();
    let main_layer = m.map().layers.iter().find(|l| l.is_streamed()).unwrap();
    assert_eq!(main_layer.name, "buildings (geometry)");
    assert_eq!(first_point(&main_layer.load_all().unwrap()), (1.0, 2.0));
    let main_saved = serde_json::to_value(&m.project).unwrap();
    assert!(main_saved.get("requires").is_none(), "{main_saved}");
    assert!(main_saved["maps"][0]["layers"][0]["source"]["table"].is_null(), "{main_saved}");
    // Copied, and without a name: the main column, as before.
    let mut c = Session::new(Project::default());
    c.run("layer.addData", &json!({"path": path, "layer": "centroid", "stream": false})).unwrap();
    c.run("layer.addData", &json!({"path": path, "stream": false})).unwrap();
    let named = |name: &str| first_point(&c.map().layers.iter().find(|l| l.name == name).unwrap().dataset);
    assert_eq!(named("buildings (centroid)"), (10.0, 20.0));
    assert_eq!(named("buildings"), (1.0, 2.0));
    // On a multi-column file, neither the file stem nor an unknown name is accepted.
    for bad in ["buildings", "nope"] {
        let e = c.run("layer.addData", &json!({"path": path, "layer": bad})).unwrap_err();
        assert!(e.contains("its geometry columns are 'geometry', 'centroid'"), "{bad}: {e}");
    }
    // Repairing a layer linked to `centroid` against a file lacking `centroid` is refused, even
    // when the replacement file's stem is `centroid`.
    let mismatch = dir.join("centroid.parquet");
    std::fs::write(&mismatch, buildings(true)).unwrap();
    let source = s.map().layers[0].source.as_ref().unwrap();
    for table in [None, Some("centroid")] {
        let err = source.relinked(mismatch.to_str().unwrap(), table).err().unwrap();
        assert!(err.contains("no geometry column 'centroid'"), "{table:?}: {err}");
    }
    // Explicitly choosing a single-column replacement's file stem succeeds and clears `table`.
    let other = dir.join("other.parquet");
    std::fs::write(&other, buildings(true)).unwrap();
    let repaired = source.relinked(other.to_str().unwrap(), Some("other")).unwrap();
    assert_eq!(repaired.table, None);
    // A legacy project (without `parquet-geometry-column` in `requires`) that saved a GeoParquet
    // `source.table` reopens at the main column and clears the legacy table so Reload/Repair work.
    let mut legacy_saved = saved.clone();
    legacy_saved.as_object_mut().unwrap().remove("requires");
    let mut legacy = Session::new(Project::default());
    legacy.run("project.openText", &json!({"text": legacy_saved.to_string()})).unwrap();
    let legacy_layer = legacy.map().layers.iter().find(|l| l.is_streamed()).unwrap();
    assert_eq!(first_point(&legacy_layer.load_all().unwrap()), (1.0, 2.0));
    assert_eq!(legacy_layer.source.as_ref().unwrap().table, None);
    assert!(legacy_layer.source.as_ref().unwrap().relinked(path.to_str().unwrap(), None).is_ok());
    std::fs::remove_dir_all(&dir).ok();
}

/// A project's layer linked to a geometry column the file no longer has is refused as the project
/// reopens, as Repair refuses it, even when the file is named like the column (#5341).
#[test]
fn a_lost_geometry_column_isnt_the_file_named_like_it() {
    let dir = std::env::temp_dir().join(format!("rustgis-parquet-lost-column-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("centroid.parquet");
    std::fs::write(&path, buildings(false)).unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path, "layer": "centroid", "stream": true})).unwrap();
    let saved = serde_json::to_value(&s.project).unwrap().to_string();
    let kept = include_str!("../../../../schema/fixtures/parquet_geometry_column_named_like_file.rgis");
    let kept = kept.replace("\"/data/centroid.parquet\"", &json!(path).to_string());
    for saved in [saved, kept] {
        std::fs::write(&path, buildings(false)).unwrap();
        let reopened = || {
            let mut t = Session::new(Project::default());
            t.run("project.openText", &json!({"text": saved})).unwrap();
            let layer = t.map().layers.first().unwrap();
            assert_eq!(layer.source.as_ref().unwrap().table.as_deref(), Some("centroid"));
            layer.load_all().map(|ds| first_point(&ds))
        };
        assert_eq!(reopened().unwrap(), (10.0, 20.0));
        std::fs::write(&path, buildings(true)).unwrap();
        let e = reopened().unwrap_err();
        assert!(e.contains("no geometry column 'centroid'"), "{e}");
    }
    // Added anew, the name is the file's, as `info.fileLayers` lists it.
    let mut n = Session::new(Project::default());
    n.run("layer.addData", &json!({"path": path, "layer": "centroid", "stream": true})).unwrap();
    assert_eq!(first_point(&n.map().layers[0].load_all().unwrap()), (1.0, 2.0));
    std::fs::remove_dir_all(&dir).ok();
}

/// A file whose main geometry column can't be read lists the ones that can, each added by its
/// name; without one it is refused, naming them (#5341).
#[test]
fn a_geoarrow_main_column_leaves_the_others_to_read() {
    let dir = std::env::temp_dir().join(format!("rustgis-parquet-geoarrow-main-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("buildings.parquet");
    std::fs::write(&path, geoarrow_buildings()).unwrap();
    let mut s = Session::new(Project::default());
    let listed = s.run("info.fileLayers", &json!({"path": path, "link": true})).unwrap();
    assert_eq!((&listed["layers"], &listed["named"]), (&json!(["centroid"]), &json!(true)), "{listed}");
    assert!(listed["link"].is_object(), "{listed}");
    // Left out or named, it says why it isn't read.
    for params in [json!({"path": path}), json!({"path": path, "layer": "geometry"})] {
        let e = s.run("layer.addData", &params).unwrap_err();
        assert!(e.contains("the GeoArrow encoding 'point'") && e.contains("not by a web address): 'centroid'"), "{e}");
    }
    let e = s.run("layer.addData", &json!({"path": path, "layer": "nowhere"})).unwrap_err();
    assert!(e.contains("no geometry column 'nowhere'"), "{e}");
    for stream in [true, false] {
        let mut s = Session::new(Project::default());
        let mark = s.notice_mark();
        s.run("layer.addData", &json!({"path": path, "layer": "centroid", "stream": stream})).unwrap();
        // That the main column isn't in the layer is said, by the loss of a column.
        let said: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.to_string(), n.loss().map(|c| c.spec().id))).collect();
        assert!(said.iter().any(|(text, loss)| text.contains("geometry") && *loss == Some("dropped.column")), "{said:?}");
        let layer = &s.map().layers[0];
        assert_eq!(layer.name, "buildings (centroid)");
        let ds = if stream { layer.load_all().unwrap() } else { layer.dataset.clone() };
        assert_eq!(first_point(&ds), (10.0, 20.0));
        if stream {
            let text = serde_json::to_value(&s.project).unwrap().to_string();
            let mut t = Session::new(Project::default());
            t.run("project.openText", &json!({"text": text})).unwrap();
            assert_eq!(first_point(&t.map().layers[0].load_all().unwrap()), (10.0, 20.0));
        }
    }
    // Beside a main column that is read, one that isn't is not taken for the file's own name.
    let columns = json!({"centroid": {"encoding": "WKB", "geometry_types": ["Point"]}, "geometry": {"encoding": "point", "geometry_types": ["Point"]}});
    let named = dir.join("geometry.parquet");
    std::fs::write(&named, buildings_of("centroid", columns)).unwrap();
    let mut t = Session::new(Project::default());
    let e = t.run("layer.addData", &json!({"path": named, "layer": "geometry"})).unwrap_err();
    assert!(e.contains("the GeoArrow encoding 'point'"), "{e}");
    // What it lists opens it.
    let listed = t.run("info.fileLayers", &json!({"path": named})).unwrap();
    assert_eq!(listed["layers"], json!(["centroid"]), "{listed}");
    t.run("layer.addData", &json!({"path": named, "layer": "centroid", "stream": true})).unwrap();
    assert_eq!(first_point(&t.map().layers[0].load_all().unwrap()), (10.0, 20.0));
    // Repair refuses it by that name too, rather than read the main column for it.
    let id = t.map().layers[0].id;
    let e = t.run("layer.repairSource", &json!({"layer": id, "path": named, "table": "geometry"})).unwrap_err();
    assert!(e.contains("the GeoArrow encoding 'point'"), "{e}");
    assert_eq!(first_point(&t.map().layers[0].load_all().unwrap()), (10.0, 20.0), "the layer is as it was");
    let mut t = Session::new(Project::default());
    t.run("layer.addData", &json!({"path": named})).unwrap();
    assert_eq!(first_point(&t.map().layers[0].load_all().unwrap()), (10.0, 20.0));
    // A file whose main column is read says nothing of names.
    std::fs::write(&path, buildings(false)).unwrap();
    let listed = Session::new(Project::default()).run("info.fileLayers", &json!({"path": path})).unwrap();
    assert!(listed["named"].is_null(), "{listed}");
    std::fs::remove_dir_all(&dir).ok();
}

/// Uploaded, a geometry column is picked by name too, and kept with the file.
#[test]
fn an_uploaded_geoparquets_geometry_column_is_picked() {
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(buildings(false));
    let mut s = Session::new(Project::default());
    s.run("layer.addDataBytes", &json!({"fileName": "buildings.parquet", "data": data, "layer": "centroid", "stream": false})).unwrap();
    assert_eq!(first_point(&s.map().layers[0].dataset), (10.0, 20.0));
    assert_eq!(s.map().layers[0].name, "buildings (centroid)");
}

/// A file of one geometry column lists and adds as it did: its file name the one layer, which
/// `"layer"` may name, and neither its file stem nor its sole column renames the layer or requires
/// `parquet-geometry-column`.
#[test]
fn a_geoparquet_of_one_geometry_column_is_as_it_was() {
    let dir = std::env::temp_dir().join(format!("rustgis-parquet-geometry-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("buildings.parquet");
    std::fs::write(&path, buildings(true)).unwrap();
    let mut s = Session::new(Project::default());
    let listed = s.run("info.fileLayers", &json!({"path": path})).unwrap();
    assert_eq!(listed["layers"], json!(["buildings"]), "{listed}");
    for (picked, stream) in [("buildings", false), ("buildings", true), ("geometry", false), ("geometry", true)] {
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path": path, "layer": picked, "stream": stream})).unwrap();
        let layer = &s.map().layers[0];
        assert_eq!(layer.name, "buildings", "picked={picked} stream={stream}");
        let ds = if stream { layer.load_all().unwrap() } else { layer.dataset.clone() };
        assert_eq!(first_point(&ds), (1.0, 2.0));
        let saved = serde_json::to_value(&s.project).unwrap();
        assert!(saved.get("requires").is_none(), "picked={picked} stream={stream}: {saved}");
        if stream {
            assert!(saved["maps"][0]["layers"][0]["source"]["table"].is_null(), "picked={picked}: {saved}");
        }
    }
    // Single-column file whose stem matches its column name keeps its bare name too.
    let same = dir.join("geometry.parquet");
    std::fs::write(&same, buildings(true)).unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": same, "layer": "geometry", "stream": true})).unwrap();
    assert_eq!(s.map().layers[0].name, "geometry");
    assert!(serde_json::to_value(&s.project).unwrap().get("requires").is_none());
    // An unknown name is still refused.
    let e = s.run("layer.addData", &json!({"path": path, "layer": "nope"})).unwrap_err();
    assert!(e.contains("no geometry column 'nope': its geometry columns are 'geometry'"), "{e}");
    std::fs::remove_dir_all(&dir).ok();
}

/// A geometry column name with trailing whitespace is preserved verbatim rather than trimmed onto
/// another column.
#[test]
fn trailing_space_geometry_column_name_is_preserved() {
    use base64::Engine;
    use parquet::basic::{Repetition, Type as PhysicalType};
    use parquet::data_type::{ByteArray, ByteArrayType};
    use parquet::schema::types::Type;
    use std::sync::Arc;

    let col = |name: &str| {
        Arc::new(Type::primitive_type_builder(name, PhysicalType::BYTE_ARRAY).with_repetition(Repetition::REQUIRED).build().unwrap())
    };
    let schema = Arc::new(Type::group_type_builder("schema").with_fields(vec![col("geom"), col("geom ")]).build().unwrap());
    let meta = json!({"encoding": "WKB", "geometry_types": ["Point"]});
    let geo = json!({"version": "1.1.0", "primary_column": "geom", "columns": {"geom": meta, "geom ": meta}}).to_string();
    let props = parquet::file::properties::WriterProperties::builder()
        .set_key_value_metadata(Some(vec![parquet::file::metadata::KeyValue::new("geo".to_string(), geo)]))
        .build();
    let mut out = Vec::new();
    let mut w = parquet::file::writer::SerializedFileWriter::new(&mut out, schema, Arc::new(props)).unwrap();
    let mut rg = w.next_row_group().unwrap();
    let wkb = |(x, y): (f64, f64)| {
        let mut b = vec![1_u8, 1, 0, 0, 0];
        b.extend(x.to_le_bytes());
        b.extend(y.to_le_bytes());
        ByteArray::from(b)
    };
    for pts in [[(1.0, 2.0)], [(10.0, 20.0)]] {
        let mut c = rg.next_column().unwrap().unwrap();
        c.typed::<ByteArrayType>().write_batch(&pts.map(wkb), None, None).unwrap();
        c.close().unwrap();
    }
    rg.close().unwrap();
    w.close().unwrap();

    let dir = std::env::temp_dir().join(format!("rustgis-parquet-space-col-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("spaced.parquet");
    std::fs::write(&path, &out).unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path, "layer": "geom ", "stream": true})).unwrap();
    assert_eq!(first_point(&s.map().layers[0].load_all().unwrap()), (10.0, 20.0));
    let saved = serde_json::to_value(&s.project).unwrap();
    assert_eq!(saved["maps"][0]["layers"][0]["source"]["table"], json!("geom "));

    let data = base64::engine::general_purpose::STANDARD.encode(&out);
    let mut u = Session::new(Project::default());
    u.run("layer.addDataBytes", &json!({"fileName": "spaced.parquet", "data": data, "layer": "geom ", "stream": false})).unwrap();
    assert_eq!(first_point(&u.map().layers[0].dataset), (10.0, 20.0));
    std::fs::remove_dir_all(&dir).ok();
}

/// Downloaded GeoParquet files ignore `"layer"` (reading the main column, matching range reads)
/// and announce that `"layer"` was ignored.
#[test]
fn downloaded_geoparquet_ignores_layer_and_reads_main_column() {
    let bytes = std::sync::Arc::new(buildings(false));
    let params = json!({"url": "https://example.org/buildings.parquet", "layer": "centroid", "stream": false});
    #[cfg(not(target_arch = "wasm32"))]
    {
        let read = crate::cmd::raster::read_download_rows("buildings.parquet", bytes.clone(), &params).unwrap();
        let crate::cmd::raster::DownloadRead::Rows(opened) = read else { panic!("expected rows") };
        let (src, whole) = *opened;
        assert_eq!(src.info().name, "buildings");
        let (ds, _) = whole.unwrap().unwrap();
        assert_eq!(first_point(&ds), (1.0, 2.0));
    }
    let mut s = Session::new(Project::default());
    let id = s.download_started();
    assert!(s.download_landed(id, (*bytes).clone()));
    let mark = s.notice_mark();
    s.run("layer.addDownload", &json!({"id": id, "url": "https://example.org/buildings.parquet", "layer": "centroid", "stream": false}))
        .unwrap();
    assert_eq!(s.map().layers[0].name, "buildings");
    assert_eq!(first_point(&s.map().layers[0].dataset), (1.0, 2.0));
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("\"layer\"") && t.contains("main geometry column")), "{said:?}");
}

/// A GeoParquet copied from a geometry column other than its main one, or read in a coordinate
/// system given to it, keeps no record to publish with, and says why; one copied from its main
/// column, named or not, keeps one.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_geoparquet_read_otherwise_than_it_is_keeps_no_record() {
    let dir = std::env::temp_dir().join(format!("rustgis-read-otherwise-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("buildings.parquet");
    std::fs::write(&path, buildings(false)).unwrap();
    let cases = [
        (json!({"path": path, "layer": "centroid", "stream": false}), Some("copied from its geometry column 'centroid', not its main one")),
        (json!({"path": path, "crs": "EPSG:3857", "stream": false}), Some("read in the coordinate system given")),
        (json!({"path": path, "layer": "geometry", "stream": false}), None),
        (json!({"path": path, "stream": false}), None),
    ];
    for (q, why) in cases {
        let mut s = Session::new(Project::default());
        let mark = s.notice_mark();
        let id = s.run("layer.addData", &q).unwrap()["layer"].as_u64().unwrap() as u32;
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        let synced = s.map().layer(id).unwrap().synced.is_some();
        match why {
            Some(why) => {
                assert!(!synced, "{q}");
                let note = format!("{why}, so RustGIS keeps no record to publish edits back to it");
                assert!(said.iter().any(|t| t.contains(&note)), "{q}: {said:?}");
                // Later, the state points to Export Features, not to adding it again the same way.
                let e = s.run("source.syncState", &json!({"layer": id})).unwrap_err();
                assert!(
                    e.contains("keeps no record of the file it was read from") && e.contains("Export Features writes it to a file"),
                    "{e}"
                );
            }
            None => {
                assert!(synced, "{q}: {said:?}");
                assert!(!said.iter().any(|t| t.contains("keeps no record")), "{q}: {said:?}");
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Layer files, map files and offline areas saved without `parquet-geometry-column` clear an unused
/// `source.table` as a project does, and read the main column (#5341).
#[test]
fn legacy_layer_and_map_files_read_the_main_column() {
    // Opening a peer's project resets what the whole process reads with, so this runs in its own.
    if crate::tests::isolate_process_test("tests::parquet_geometry_columns::legacy_layer_and_map_files_read_the_main_column") {
        return;
    }
    let dir = std::env::temp_dir().join(format!("rustgis-parquet-legacy-files-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("buildings.parquet");
    std::fs::write(&path, buildings(false)).unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path, "layer": "centroid", "stream": true})).unwrap();
    let id = s.map().layers.iter().find(|l| l.is_streamed()).unwrap().id;
    let layer = serde_json::to_value(s.map().layer(id).unwrap()).unwrap();
    let mut map = serde_json::to_value(s.map()).unwrap();
    map["format"] = json!(2);
    // Each as saved before the capability: no `requires` for the column, a value in `source.table`.
    let group = json!({"format": 2, "requires": ["layer-group"], "groups": [], "layers": [layer.clone()]});
    let files = [
        ("layer.addLayerFile", "one.rgislyr", layer),
        ("layer.addLayerFile", "group.rgislyr", group),
        ("map.import", "map.rgismap", map.clone()),
    ];
    for (command, name, file) in files {
        // As saved before the capability, then as saved with it, which keeps the column it names.
        for (required, table, point) in [(false, None, (1.0, 2.0)), (true, Some("centroid"), (10.0, 20.0))] {
            let mut file = file.clone();
            if required {
                let mut requires = file["requires"].as_array().cloned().unwrap_or_default();
                requires.push(json!(crate::project::PARQUET_GEOMETRY_COLUMN));
                file["requires"] = json!(requires);
            }
            let file_path = dir.join(name);
            std::fs::write(&file_path, file.to_string()).unwrap();
            let mut t = Session::new(Project::default());
            t.run(command, &json!({"path": file_path})).unwrap_or_else(|e| panic!("{name}: {e}"));
            let added = t.project.maps.iter().flat_map(|m| &m.layers).find(|l| l.is_streamed()).unwrap_or_else(|| panic!("{name}"));
            assert_eq!(added.source.as_ref().unwrap().table.as_deref(), table, "{name}");
            assert_eq!(first_point(&added.load_all().unwrap()), point, "{name}");
        }
    }
    // The fixture, opened as a saved project and as a peer's (the browser's embedding page).
    let fixture = include_str!("../../../../schema/fixtures/parquet_geometry_column_legacy.rgis");
    let tables = |project: &Project| -> Vec<Option<String>> {
        let layers = project.maps.iter().flat_map(|m| &m.layers).chain(&project.offline_areas[0].data.layers);
        layers.map(|l| l.source.as_ref().and_then(|source| source.table.clone())).collect()
    };
    assert_eq!(tables(&Project::from_json(fixture).unwrap()), [None, None]);
    let mut peer = Session::new(Project::default());
    peer.open_peer_text(crate::peer::Peer::Embedder, fixture).unwrap();
    assert_eq!(tables(&peer.project), [None, None], "a peer's project");
    let _ = std::fs::remove_dir_all(&dir);
}
