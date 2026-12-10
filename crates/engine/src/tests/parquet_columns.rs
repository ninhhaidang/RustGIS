//! `"columns"`: a GeoParquet's nested columns read as fields (#3889).

use rustgis_data::Value as Cell;
use serde_json::json;

use crate::{Project, Session};

/// Two points with a bbox covering, a struct `names` and a list of structs `address_levels`, as
/// Overture's files hold them. The second row's `names` is null and its list empty.
fn nested_geoparquet() -> Vec<u8> {
    use parquet::data_type::{ByteArray, ByteArrayType, DoubleType, Int32Type};
    let message = "message schema { required binary geometry; optional int32 n; \
        required group bbox { required double xmin; required double ymin; required double xmax; required double ymax; } \
        optional group names { optional binary primary (UTF8); } \
        optional group address_levels (LIST) { repeated group list { optional group element { optional binary value (UTF8); } } } }";
    let schema = std::sync::Arc::new(parquet::schema::parser::parse_message_type(message).unwrap());
    let geo = r#"{"version":"1.1.0","primary_column":"geometry","columns":{"geometry":{"encoding":"WKB","geometry_types":["Point"],"covering":{"bbox":{"xmin":["bbox","xmin"],"ymin":["bbox","ymin"],"xmax":["bbox","xmax"],"ymax":["bbox","ymax"]}}}}}"#;
    let props = parquet::file::properties::WriterProperties::builder()
        .set_key_value_metadata(Some(vec![parquet::file::metadata::KeyValue::new("geo".to_string(), geo.to_string())]))
        .build();
    let mut out = Vec::new();
    let mut w = parquet::file::writer::SerializedFileWriter::new(&mut out, schema, std::sync::Arc::new(props)).unwrap();
    let mut rg = w.next_row_group().unwrap();
    let points = [(1.0_f64, 2.0_f64), (3.0, 4.0)];
    let wkb = |(x, y): (f64, f64)| {
        let mut b = vec![1_u8, 1, 0, 0, 0];
        b.extend(x.to_le_bytes());
        b.extend(y.to_le_bytes());
        ByteArray::from(b)
    };
    let mut col = rg.next_column().unwrap().unwrap();
    col.typed::<ByteArrayType>().write_batch(&points.map(wkb), None, None).unwrap();
    col.close().unwrap();
    let mut col = rg.next_column().unwrap().unwrap();
    col.typed::<Int32Type>().write_batch(&[7, 8], Some(&[1, 1]), None).unwrap();
    col.close().unwrap();
    // xmin, ymin, xmax, ymax: a point's box is the point.
    for y in [false, true, false, true] {
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<DoubleType>().write_batch(&points.map(|p| if y { p.1 } else { p.0 }), None, None).unwrap();
        col.close().unwrap();
    }
    let mut col = rg.next_column().unwrap().unwrap();
    col.typed::<ByteArrayType>().write_batch(&[ByteArray::from("Rua A")], Some(&[2, 0]), None).unwrap();
    col.close().unwrap();
    let mut col = rg.next_column().unwrap().unwrap();
    col.typed::<ByteArrayType>()
        .write_batch(&[ByteArray::from("MG"), ByteArray::from("Viçosa")], Some(&[4, 4, 1]), Some(&[0, 1, 0]))
        .unwrap();
    col.close().unwrap();
    rg.close().unwrap();
    w.close().unwrap();
    out
}

const COLUMNS: [&str; 4] = ["names.primary", "address_levels", "nope", "bbox.xmin"];

/// The fields and the nested columns' values of [`nested_geoparquet`] read with [`COLUMNS`].
fn read_as_asked(ds: &rustgis_data::Dataset) {
    let names: Vec<&str> = ds.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["n", "names.primary", "address_levels"]);
    let rows: Vec<Vec<Cell>> = ds.features.iter().map(|f| f.attrs[1..].to_vec()).collect();
    assert_eq!(
        rows,
        [
            vec![Cell::Text("Rua A".into()), Cell::Text(r#"[{"value":"MG"},{"value":"Viçosa"}]"#.into())],
            vec![Cell::Null, Cell::Text("[]".into())]
        ]
    );
}

/// What `layer.addData` / `layer.addUrl` said about the paths it didn't read.
fn said_left_out(s: &Session, mark: u64) {
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("1 column asked for isn't in the file: nope")), "{said:?}");
    assert!(said.iter().any(|t| t.contains("bbox.xmin (the geometry's bounding box, not an attribute)")), "{said:?}");
}

/// A linked file read in place keeps `columns` with the layer: the project names what it needs, and
/// reads the same fields when it opens again.
#[test]
fn a_linked_geoparquets_columns_are_read_and_kept_with_the_layer() {
    let dir = std::env::temp_dir().join(format!("rustgis-parquet-columns-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("addresses.parquet");
    std::fs::write(&path, nested_geoparquet()).unwrap();
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path, "stream": true, "columns": COLUMNS})).unwrap();
    said_left_out(&s, mark);
    read_as_asked(&s.map().layers.iter().find(|l| l.is_streamed()).unwrap().load_all().unwrap());
    let saved = serde_json::to_value(&s.project).unwrap();
    assert_eq!(saved["requires"], json!([crate::project::PARQUET_COLUMNS]));
    assert_eq!(saved["maps"][0]["layers"][0]["source"]["columns"], json!(COLUMNS));
    let mut t = Session::new(Project::default());
    t.run("project.openText", &json!({"text": saved.to_string()})).unwrap();
    read_as_asked(&t.map().layers.iter().find(|l| l.is_streamed()).unwrap().load_all().unwrap());
    // Copied into the project, the fields are the layer's own.
    let mut c = Session::new(Project::default());
    let mark = c.notice_mark();
    c.run("layer.addData", &json!({"path": path, "stream": false, "columns": COLUMNS})).unwrap();
    said_left_out(&c, mark);
    read_as_asked(&c.map().layers[0].dataset);
    std::fs::remove_dir_all(&dir).ok();
}

/// By its web address: read in place by range, and the layer reads the columns again when the
/// project opens; from a server without byte ranges, downloaded whole with them.
#[test]
fn a_geoparquets_columns_are_read_by_its_address() {
    let (base, _) = crate::tests::serve_ranges(nested_geoparquet());
    let url = format!("{base}/addresses.parquet");
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    let r = s.run("layer.addUrl", &json!({"url": url, "columns": COLUMNS})).unwrap();
    assert_eq!(r["inPlace"], json!(true), "{r}");
    said_left_out(&s, mark);
    read_as_asked(&s.map().layers[0].load_all().unwrap());
    let saved = serde_json::to_value(&s.project).unwrap();
    let mut again: rustgis_map::source::SourceLayer = serde_json::from_value(saved["maps"][0]["layers"][0]["source"].clone()).unwrap();
    let _ = again.open();
    again.wait_open(std::time::Duration::from_secs(10)).unwrap();
    read_as_asked(&again.read_all().unwrap().0);
    let (plain, _) = crate::tests::serve_file(nested_geoparquet(), false);
    let mut w = Session::new(Project::default());
    w.run("layer.addUrl", &json!({"url": format!("{plain}/addresses.parquet"), "columns": COLUMNS})).unwrap();
    read_as_asked(&w.map().layers[0].load_all().unwrap());
}

/// Overture's files are read with the columns `overture.add` passes them (its type's own unless
/// `"columns"` says otherwise).
#[test]
fn overtures_files_are_read_with_its_columns() {
    let (base, _) = crate::tests::serve_ranges(nested_geoparquet());
    let mut s = Session::new(Project::default());
    let urls = [format!("{base}/addresses.parquet")];
    // Registers the command the files are added by.
    crate::tests::catalog_files(&mut s, &[]).ok();
    s.run("test.catalogFiles", &json!({"urls": urls, "columns": ["names.primary", "address_levels"]})).unwrap();
    read_as_asked(&s.map().layers[0].load_all().unwrap());
    let own = |p: serde_json::Value, ty| crate::cmd::catalogs::overture_columns(&p, ty).unwrap();
    assert_eq!(own(json!({}), "address"), ["address_levels"]);
    assert_eq!(own(json!({}), "segment"), ["names.primary"]);
    assert!(own(json!({}), "building").is_empty() && own(json!({"columns": []}), "address").is_empty());
    assert_eq!(own(json!({"columns": ["names"]}), "place"), ["names"]);
}

/// `"columns"` for another kind of file, or a part of a GeoParquet (`bbox`), is refused rather
/// than left unread.
#[test]
fn columns_for_another_reader_are_refused() {
    let only = "\"columns\" reads nested columns of a GeoParquet file only";
    let mut s = Session::new(Project::default());
    let e = s.run("layer.addData", &json!({"path": "roads.geojson", "columns": ["a"]})).unwrap_err();
    assert!(e.contains(only), "{e}");
    let e = s.run("layer.addUrl", &json!({"url": "https://x.org/a.parquet", "bbox": [0, 0, 1, 1], "columns": ["a"]})).unwrap_err();
    assert!(e.contains(only), "{e}");
    let e = s.run("layer.addUrl", &json!({"url": "https://x.org/a.parquet", "columns": "names"})).unwrap_err();
    assert!(e.contains("\"columns\" is a list of column paths"), "{e}");
    assert!(s.map().layers.is_empty());
}

/// The desktop app's read ahead of a copied file (a download, an upload, `open_read`) reads it
/// with its `columns`, off the frame as without them; one read in place is left to the command.
/// The command reads the same bytes with them too (here without a read ahead, which ends in the
/// same `add_source_read`).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_file_with_columns_is_read_ahead_with_them() {
    let bytes = std::sync::Arc::new(nested_geoparquet());
    let read = |p: serde_json::Value| crate::cmd::layer::open_read("addresses.parquet", bytes.clone(), None, &p).unwrap().1;
    let (ds, _) = read(json!({"stream": false, "columns": ["names.primary", "address_levels"]})).unwrap().unwrap();
    read_as_asked(&ds);
    assert!(read(json!({"stream": true, "columns": ["names.primary"]})).is_none());
    // The command reads them from the same bytes.
    let mut s = Session::new(Project::default());
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(bytes.as_slice());
    let p = json!({"fileName": "addresses.parquet", "data": data, "stream": false, "columns": ["names.primary", "address_levels"]});
    s.run("layer.addDataBytes", &p).unwrap();
    read_as_asked(&s.map().layers[0].dataset);
}

/// A Parquet table by its address, and Overture's map tiles, have no nested columns to read:
/// `"columns"` is refused, not left unread.
#[test]
fn columns_for_a_table_by_address_or_overtures_tiles_are_refused() {
    use rustgis_data::{Dataset, Feature, Field, FieldType, GeometryType};
    let mut table = Dataset::new("t", GeometryType::None, vec![Field::new("n", FieldType::Integer)]);
    table.features.push_row(Feature { id: 1, geometry: None, attrs: vec![Cell::Int(7)] });
    let (base, _) = crate::tests::serve_ranges(rustgis_data::source::parquet::write(&table).unwrap());
    let mut s = Session::new(Project::default());
    let e = s.run("layer.addUrl", &json!({"url": format!("{base}/t.parquet"), "columns": ["n"]})).unwrap_err();
    assert!(e.contains("\"columns\" reads nested columns of a GeoParquet file only"), "{e}");
    // The app's read of a table by range lands as rows: `"columns"` is refused there too.
    s.landed_reads.push((42, Box::new((table.clone(), rustgis_data::ReadReport::default()))));
    let e = s.run("layer.addDownload", &json!({"id": 42, "url": format!("{base}/t.parquet"), "columns": ["n"]})).unwrap_err();
    assert!(e.contains("\"columns\" reads nested columns of a GeoParquet file only"), "{e}");
    // Its rows aren't kept for a download that won't land.
    assert!(s.landed_reads.is_empty());
    let e = s.run("overture.add", &json!({"theme": "addresses", "tiles": true, "columns": ["names"]})).unwrap_err();
    assert!(e.contains("\"columns\" is for the features in view"), "{e}");
    assert!(s.map().layers.is_empty() && s.map().tiles.is_empty());
}
