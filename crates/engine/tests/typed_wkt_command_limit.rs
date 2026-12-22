//! Command entry points count WKT they are given against the typed WKT limit. Its own test binary:
//! the custom-system table is global to the process.

use base64::Engine;
use rustgis_data::raster::Crs;
use rustgis_data::raster::crs::CustomCrs;
use rustgis_engine::cmd::reads::read_ahead;
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

fn custom_wkt(i: usize) -> String {
    let lon = 10.0 + i as f64 * 0.01;
    let fe = 500_000 + i * 10;
    format!(
        r#"PROJCS["Custom {i}",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",{lon}],PARAMETER["scale_factor",0.9996],PARAMETER["false_easting",{fe}],PARAMETER["false_northing",0],UNIT["metre",1]]"#
    )
}

fn custom_proj(i: usize) -> String {
    let lon = 10.0 + i as f64 * 0.01;
    format!("+proj=tmerc +lat_0=0 +lon_0={lon} +k=0.9996 +x_0=500000 +y_0=0 +datum=WGS84 +units=m +no_defs")
}

fn gcp_text(wkt: &str) -> String {
    format!("#CRS: {wkt}\n1,2,3,4\n")
}

#[test]
fn command_wkt_is_refused_past_the_typed_limit() {
    let mut s = Session::new(Project::default());
    for i in 0..256 {
        s.run("raster.gcpRead", &json!({"text": gcp_text(&custom_wkt(i)), "format": "csv"}))
            .unwrap_or_else(|e| panic!("typed WKT {i}: {e}"));
    }

    let grid = base64::engine::general_purpose::STANDARD.encode("ncols 1\nnrows 1\nxllcorner 0\nyllcorner 0\ncellsize 1\n7\n");
    let e = s.run("layer.addDataBytes", &json!({"fileName": "grid.asc", "data": grid, "crs": custom_wkt(300)})).unwrap_err();
    assert!(e.contains("too many") && e.contains("WKT"), "{e}");

    let e = s.run("raster.gcpRead", &json!({"text": gcp_text(&custom_wkt(301)), "format": "csv"})).unwrap_err();
    assert!(e.contains("too many") && e.contains("WKT"), "{e}");

    // A control point file picked in the Georeference section is read as a file, one whose WKT is rewritten (no datum) too.
    let no_datum = custom_wkt(310).replace(r#"DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],"#, "");
    for wkt in [custom_wkt(309), no_datum] {
        let params = json!({"text": gcp_text(&wkt), "format": "csv"});
        s.picked_file_text = true;
        let read = s.run("raster.gcpRead", &params);
        s.picked_file_text = false;
        assert!(read.is_ok_and(|r| r["crs"].as_str().is_some_and(|c| c.contains("Custom 3"))), "{wkt}");
    }

    // A system already typed in a command is found in the table, not refused again.
    s.run("layer.addDataBytes", &json!({"fileName": "grid.asc", "data": grid, "crs": custom_wkt(0)}))
        .unwrap_or_else(|e| panic!("already typed WKT: {e}"));
    assert_eq!(s.map().layers.len(), 1);

    let refused = |s: &mut Session, command: &str, params: Value| {
        let e = s.run(command, &params).expect_err(command);
        assert!(e.contains("too many") && e.contains("WKT"), "{command}: {e}");
    };
    refused(&mut s, "map.goToXY", json!({"x": 500000, "y": 0, "crs": custom_wkt(302)}));
    refused(&mut s, "zarr.series", json!({"lon": 0, "lat": 0, "path": "no-such-store", "crs": custom_wkt(303)}));
    let database = "postgresql://user@127.0.0.1:1/none";
    refused(&mut s, "layer.addDatabase", json!({"database": database, "crs": custom_wkt(304)}));
    let e = read_ahead(&mut s, "layer.addDatabase", &json!({"database": database, "crs": custom_wkt(305)})).err().unwrap_or_default();
    assert!(e.contains("too many") && e.contains("WKT"), "database read-ahead: {e}");

    // A Shapefile's read-ahead, in place or whole, leaves the refused system out of the table, so
    // the command after it still refuses it.
    let dir = std::env::temp_dir().join(format!("rustgis-typed-wkt-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let shp = dir.join("point.shp").display().to_string();
    let mut fixture = Session::new(Project::default());
    fixture.run("layer.addDataText", &json!({"fileName": "point.csv", "text": "x,y\n1,2\n"})).unwrap();
    fixture.run("share.exportLayer", &json!({"layer": "point", "path": shp})).unwrap();
    for (i, stream) in [(306, true), (307, false)] {
        let params = json!({"path": shp, "stream": stream, "crs": custom_wkt(i)});
        drop(read_ahead(&mut s, "layer.addData", &params));
        refused(&mut s, "layer.addData", params);
    }
    // A zip's note on the system given is made before its layers are read.
    let zip = dir.join("junk.zip").display().to_string();
    std::fs::write(&zip, b"not a zip").unwrap();
    refused(&mut s, "layer.addData", json!({"path": zip, "crs": custom_wkt(308)}));
    // A raster GDAL converts, by its path and as bytes: refused before GDAL is looked for.
    let image = dir.join("scene.img").display().to_string();
    std::fs::write(&image, b"not an image").unwrap();
    let params = json!({"path": image, "crs": custom_wkt(311)});
    drop(read_ahead(&mut s, "layer.addData", &params));
    refused(&mut s, "layer.addData", params);
    refused(&mut s, "layer.addDataBytes", json!({"fileName": "scene.jp2", "data": grid, "crs": custom_wkt(312)}));

    // A PROJ string given for a raster GDAL converts is counted against the PROJ strings'.
    for i in 0..256 {
        Crs::parse_typed(&custom_proj(i)).unwrap_or_else(|e| panic!("typed PROJ string {i}: {e}"));
    }
    let refused_proj = |s: &mut Session, command: &str, params: Value| {
        let e = s.run(command, &params).expect_err(command);
        assert!(e.contains("too many") && e.contains("PROJ"), "{command}: {e}");
    };
    refused_proj(&mut s, "layer.addData", json!({"path": image, "crs": custom_proj(300)}));
    refused_proj(&mut s, "layer.addDataBytes", json!({"fileName": "scene.jp2", "data": grid, "crs": custom_proj(301)}));
    // An overlong PROJ string is refused before GDAL can take it uncounted.
    let long_proj = format!("{}{}", custom_proj(304), " +no_defs".repeat(120));
    let e = s.run("layer.addData", &json!({"path": image, "crs": long_proj})).unwrap_err();
    assert!(e.contains("too long"), "{e}");
    // DuckDB converts a file's tables itself: a system given for one takes no place, and isn't refused for want of it.
    let duckdb = dir.join("none.duckdb").display().to_string();
    let e = s.run("layer.addDatabase", &json!({"database": duckdb, "crs": custom_proj(303)}));
    assert!(e.as_ref().is_err_and(|e| !e.contains("too many")), "{e:?}");
    // So is the projection a GeoTIFF of the map registers; a file's system still is.
    s.run("map.projection", &json!({"type": "local:10,20"})).unwrap();
    let out = dir.join("map.tif").display().to_string();
    refused_proj(&mut s, "share.exportMap", json!({"path": out, "width": 64, "height": 64}));
    Crs::custom(CustomCrs { proj4: custom_proj(302), label: "file".into(), ..CustomCrs::default() }).unwrap();
    std::fs::remove_dir_all(&dir).ok();
}
