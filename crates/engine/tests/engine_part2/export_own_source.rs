//! Feature and table exports refuse to write over the file a layer or table was read from (#3567),
//! as tool outputs already do: a row limit or a definition query would cut the source itself.

use rustgis_engine::Project;
use serde_json::json;

/// A folder removed however the test ends.
struct Dir(std::path::PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir(name: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("rustgis-export-own-source-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

const ROWS: &str = "code,name,value\n1,Alpha,10\n2,Beta,20\n3,Gamma,30\n";
const POINTS: &str = r#"{"type":"FeatureCollection","features":[
{"type":"Feature","properties":{"n":1},"geometry":{"type":"Point","coordinates":[1,1]}},
{"type":"Feature","properties":{"n":2},"geometry":{"type":"Point","coordinates":[2,2]}}]}"#;

#[test]
fn export_table_refuses_its_own_csv_and_writes_another() {
    let d = dir("table");
    let source = d.0.join("origem.csv");
    std::fs::write(&source, ROWS).unwrap();
    let mut s = crate::common::new_session(Project::default());
    s.run("layer.addData", &json!({"path": source})).unwrap();
    assert!(s.project.tables.iter().any(|t| t.dataset.name == "origem"));

    let error = s.run("share.exportTable", &json!({"table": "origem", "path": source, "limit": 1})).unwrap_err();
    assert!(error.contains("destination is the source of table 'origem'; choose a different output file"), "{error}");
    assert_eq!(std::fs::read_to_string(&source).unwrap(), ROWS);

    let other = d.0.join("first.csv");
    s.run("share.exportTable", &json!({"table": "origem", "path": other, "limit": 1})).unwrap();
    assert_eq!(std::fs::read_to_string(&other).unwrap().lines().count(), 2);
    assert_eq!(std::fs::read_to_string(&source).unwrap(), ROWS);
}

#[test]
fn export_layer_refuses_its_own_geojson_and_writes_another() {
    let d = dir("layer");
    let source = d.0.join("pontos.geojson");
    std::fs::write(&source, POINTS).unwrap();
    let mut s = crate::common::new_session(Project::default());
    s.run("layer.addData", &json!({"path": source})).unwrap();
    s.run("layer.definitionQuery", &json!({"layer": "pontos", "where": "n = 1"})).unwrap();

    let error = s.run("share.exportLayer", &json!({"layer": "pontos", "path": source})).unwrap_err();
    assert!(error.contains("destination is the source of layer 'pontos'; choose a different output file"), "{error}");
    assert_eq!(std::fs::read_to_string(&source).unwrap(), POINTS);

    let other = d.0.join("one.geojson");
    s.run("share.exportLayer", &json!({"layer": "pontos", "path": other})).unwrap();
    let written: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&other).unwrap()).unwrap();
    assert_eq!(written["features"].as_array().unwrap().len(), 1);
}

/// The raster commands that write a `path` refuse one another layer reads, before anything is made, and
/// leave the file and the map as they were (#6200). A file nothing reads is still replaced.
#[test]
fn raster_commands_refuse_another_layers_file_and_write_a_free_one() {
    let d = dir("raster");
    let grid = d.0.join("dem.asc");
    std::fs::write(&grid, "ncols 2\nnrows 2\nxllcorner 10\nyllcorner 40\ncellsize 1\n1 2\n3 4").unwrap();
    let area = d.0.join("area.geojson");
    std::fs::write(
        &area,
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"n":1},
"geometry":{"type":"Polygon","coordinates":[[[10,40],[12,40],[12,42],[10,42],[10,40]]]}}]}"#,
    )
    .unwrap();
    let (held, free) = (d.0.join("held.tif"), d.0.join("free.tif"));
    let mut s = crate::common::new_session(Project::default());
    s.run("layer.addData", &json!({"path": grid, "name": "dem"})).unwrap();
    s.run("layer.addData", &json!({"path": area, "name": "area"})).unwrap();
    s.run("share.exportRaster", &json!({"layer": "dem", "path": held})).unwrap();
    s.run("layer.addData", &json!({"path": held, "name": "held"})).unwrap();
    let before = std::fs::read(&held).unwrap();

    for (id, mut p) in [
        ("raster.project", json!({"layer": "dem", "crs": 3857, "cellSize": 50_000, "name": "projected"})),
        ("raster.rasterize", json!({"layer": "area", "value": 7, "crs": 3857, "cellSize": 50_000, "name": "burned"})),
        ("raster.mosaic", json!({"inputs": ["dem", "dem"], "name": "joined"})),
        ("share.exportRaster", json!({"layer": "dem"})),
        ("share.exportRaster", json!({"layer": "held"})),
    ] {
        let layers = s.map().layers.len();
        p["path"] = json!(held);
        let error = s.run(id, &p).unwrap_err();
        assert!(error.contains("held.tif: destination is the source of layer 'held'; choose a different output file"), "{id}: {error}");
        assert_eq!(std::fs::read(&held).unwrap(), before, "{id} left the file as it was");
        assert_eq!(s.map().layers.len(), layers, "{id} added no layer");

        std::fs::write(&free, "an old file").unwrap();
        p["path"] = json!(free);
        s.run(id, &p).unwrap_or_else(|e| panic!("{id}: {e}"));
        assert_ne!(std::fs::read(&free).unwrap(), b"an old file", "{id} wrote its file");
        // The layer made reads the file: gone, the file is free again.
        if let Some(name) = p["name"].as_str() {
            s.run("layer.remove", &json!({"layer": name})).unwrap();
        }
    }
}

/// The rows of `table` in GeoPackage `path`, read apart from the session.
fn rows(path: &std::path::Path, table: &str) -> i64 {
    let db = rusqlite::Connection::open(path).unwrap();
    db.query_row(&format!("SELECT count(*) FROM \"{table}\""), [], |r| r.get(0)).unwrap()
}

/// In a GeoPackage a layer was read from, a new file and the layer's own table replaced are
/// refused; a table added beside it, or another table replaced, leaves its rows alone. A layer
/// read whole doesn't keep its table's name: any table it replaces there is refused.
#[test]
fn export_layer_into_its_own_geopackage_keeps_its_table() {
    let d = dir("gpkg");
    let geojson = d.0.join("pontos.geojson");
    std::fs::write(&geojson, POINTS).unwrap();
    let source = d.0.join("pontos.gpkg");
    let mut s = crate::common::new_session(Project::default());
    s.run("layer.addData", &json!({"path": geojson})).unwrap();
    s.run("share.exportLayer", &json!({"layer": "pontos", "path": source})).unwrap();
    s.run("layer.addData", &json!({"path": source, "name": "Whole"})).unwrap();
    s.run("layer.addData", &json!({"path": source, "layer": "pontos", "stream": true, "name": "Streamed"})).unwrap();
    for layer in ["Whole", "Streamed"] {
        s.run("layer.definitionQuery", &json!({"layer": layer, "where": "n = 1"})).unwrap();
    }

    let error = s.run("share.exportLayer", &json!({"layer": "pontos", "path": source})).unwrap_err();
    assert!(error.contains("destination is the source of layer"), "{error}");
    for layer in ["Whole", "Streamed"] {
        let own = json!({"layer": layer, "path": source, "mode": "replaceTable", "tableName": "pontos"});
        let error = s.run("share.exportLayer", &own).unwrap_err();
        assert!(error.contains(&format!("destination is the source of layer '{layer}'")), "{error}");
    }
    assert_eq!(rows(&source, "pontos"), 2);

    s.run("share.exportLayer", &json!({"layer": "pontos", "path": source, "mode": "addTable", "tableName": "copia"})).unwrap();
    assert_eq!((rows(&source, "pontos"), rows(&source, "copia")), (2, 2));
    let other = json!({"layer": "Whole", "path": source, "mode": "replaceTable", "tableName": "copia"});
    assert!(s.run("share.exportLayer", &other).unwrap_err().contains("source of layer 'Whole'"));
    s.run("share.exportLayer", &json!({"layer": "Streamed", "path": source, "mode": "replaceTable", "tableName": "copia"})).unwrap();
    assert_eq!((rows(&source, "pontos"), rows(&source, "copia")), (2, 1));
}

/// A Shapefile export writes its `.dbf` beside the `.shp`: data read from that `.dbf`, as the
/// Shapefile's layer or as a table on its own, refuses it.
#[test]
fn export_layer_to_a_shapefile_beside_a_loaded_dbf_is_refused() {
    let d = dir("shp");
    let geojson = d.0.join("pontos.geojson");
    std::fs::write(&geojson, POINTS).unwrap();
    let shp = d.0.join("roads.shp");
    let dbf = shp.with_extension("dbf");
    for alone in [false, true] {
        let mut s = crate::common::new_session(Project::default());
        s.run("layer.addData", &json!({"path": geojson})).unwrap();
        s.run("share.exportLayer", &json!({"layer": "pontos", "path": shp})).unwrap();
        if alone {
            for ext in ["shp", "shx", "prj", "cpg"] {
                let _ = std::fs::remove_file(shp.with_extension(ext));
            }
        }
        let before = std::fs::read(&dbf).unwrap();
        let added = s.run("layer.addData", &json!({"path": dbf})).unwrap();
        let (kind, name) = match added["table"].as_str() {
            Some(table) => ("table", table.to_string()),
            None => ("layer", s.map().layer(added["layer"].as_u64().unwrap_or_else(|| panic!("{added}")) as u32).unwrap().name.clone()),
        };
        assert_eq!(kind, if alone { "table" } else { "layer" }, "{added}");
        s.run("layer.definitionQuery", &json!({"layer": "pontos", "where": "n = 1"})).unwrap();

        let error = s.run("share.exportLayer", &json!({"layer": "pontos", "path": shp})).unwrap_err();
        assert!(error.contains(&format!("destination is the source of {kind} '{name}'")), "{error}");
        assert_eq!(std::fs::read(&dbf).unwrap(), before);
    }
}
