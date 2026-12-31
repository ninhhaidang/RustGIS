//! A GeoTIFF member of a zip is a raster layer when `layer` names it (#3886).

use super::common::{new_session, world};
use super::scaled_raster_fixture::scaled_tiff;
use base64::Engine;
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

fn tiff(fill: f32) -> Vec<u8> {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let gt = GeoTransform { origin_x: 10.0, origin_y: 45.04, pixel_width: 0.01, pixel_height: -0.01 };
    let r = Raster::new("m", 5, 4, vec![vec![fill; 20]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    geotiff::write(&r, 0).unwrap()
}

fn zip() -> Vec<u8> {
    let entries =
        vec![("d/a.tif".to_string(), tiff(1.0)), ("d/b.tif".to_string(), tiff(2.0)), ("d/legend.txt".to_string(), b"legend".to_vec())];
    rustgis_data::zip::write(&entries).unwrap()
}

fn first_value(s: &Session, id: u32) -> f32 {
    s.map().layer(id).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap().bands[0].data[0]
}

#[test]
fn a_geotiff_member_picked_with_layer_is_a_raster_layer() {
    let data = base64::engine::general_purpose::STANDARD.encode(zip());
    let mut s = world();
    let added = s.run("layer.addDataBytes", &json!({"fileName": "t.zip", "data": data, "layer": "d/b.tif"})).unwrap();
    let id = added["layer"].as_u64().unwrap() as u32;
    assert_eq!(first_value(&s, id), 2.0);
    assert_eq!(s.map().layer(id).unwrap().name, "b");
    // Its file name picks it when no other member has it.
    let by_name = s.run("layer.addDataBytes", &json!({"fileName": "t.zip", "data": data, "layer": "A.TIF", "name": "first"})).unwrap();
    assert_eq!(first_value(&s, by_name["layer"].as_u64().unwrap() as u32), 1.0);
    // The way back.
    let before = s.map().layers.len();
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.map().layers.len(), before - 1);
}

/// Removed however the test ends, and its own each run.
struct Dir(std::path::PathBuf);

impl Dir {
    fn new(what: &str) -> Dir {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("rustgis-zip-geotiff-{what}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_geotiff_member_of_a_zip_on_disk_is_read_by_add_data() {
    let dir = Dir::new("disk");
    let path = dir.0.join("t.zip");
    std::fs::write(&path, zip()).unwrap();
    let mut s = world();
    let added = s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": "d/a.tif"})).unwrap();
    assert_eq!(first_value(&s, added["layer"].as_u64().unwrap() as u32), 1.0);
}

/// A zip with one GeoTIFF whose cells are 7 (and one 3), and the sidecar naming 7 no-data and the band.
fn zip_with_sidecar() -> Vec<u8> {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let gt = GeoTransform { origin_x: 10.0, origin_y: 45.04, pixel_width: 0.01, pixel_height: -0.01 };
    let mut cells = vec![7.0f32; 20];
    cells[0] = 3.0;
    let r = Raster::new("m", 5, 4, vec![cells], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let pam =
        br#"<PAMDataset><PAMRasterBand band="1"><Description>Mean</Description><NoDataValue>7</NoDataValue></PAMRasterBand></PAMDataset>"#;
    rustgis_data::zip::write(&[("d/m.tif".to_string(), geotiff::write(&r, 0).unwrap()), ("d/m.tif.aux.xml".to_string(), pam.to_vec())])
        .unwrap()
}

/// The member's file as the zip holds it.
fn member_of(zipped: &[u8], name: &str) -> Vec<u8> {
    rustgis_data::zip::read(zipped).unwrap().into_iter().find(|(n, _)| n == name).unwrap().1
}

#[test]
fn a_sidecar_in_the_zip_applies_to_this_session_and_the_project_keeps_the_member_as_it_is() {
    use rustgis_data::raster::geotiff;
    let dir = Dir::new("saved");
    let zipped = zip_with_sidecar();
    let original = geotiff::read(std::io::Cursor::new(member_of(&zipped, "d/m.tif")), "m").unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(&zipped);
    let mut s = world();
    let mark = s.notice_mark();
    let added = s.run("layer.addDataBytes", &json!({"fileName": "t.zip", "data": data, "layer": "d/m.tif"})).unwrap();
    let id = added["layer"].as_u64().unwrap() as u32;
    let look = |s: &Session, id: u32| {
        let r = s.map().layer(id).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap().clone();
        (r.nodata, r.bands[0].name.clone(), r.bands[0].data.iter().filter(|v| r.is_valid(**v)).count())
    };
    assert_eq!(look(&s, id), (Some(7.0), "Mean".to_string(), 1));
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    let note = "d/m.tif.aux.xml: its settings apply to this session only; the project keeps the GeoTIFF as it is in the zip";
    assert!(said.iter().any(|t| t.contains(note)), "{said:?}");
    // Saved and opened, the layer is the file the zip held: its pixels, system, place and type.
    let path = dir.0.join("p.rgis");
    s.run("project.saveAs", &json!({"path": path.display().to_string()})).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
    let reopened = t.map().layers.iter().find(|l| l.name == "m").unwrap().id;
    let r = t.map().layer(reopened).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap().clone();
    assert_eq!(
        (r.transform, r.crs, r.bands[0].data.clone(), r.data_type.clone()),
        (original.transform, original.crs, original.bands[0].data.clone(), original.data_type.clone())
    );
    assert_eq!(r.nodata, original.nodata);
}

#[test]
fn what_is_given_for_tables_is_said_to_be_left_out_of_a_geotiff_member() {
    let data = base64::engine::general_purpose::STANDARD.encode(zip());
    let said = |extra: Value| {
        let mut s = world();
        let mark = s.notice_mark();
        let mut p = json!({"fileName": "t.zip", "data": data, "layer": "d/a.tif"});
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        s.run("layer.addDataBytes", &p).unwrap();
        s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("given with a GeoTIFF member")).collect::<Vec<_>>()
    };
    let one = said(json!({"crs": "EPSG:4326"}));
    assert_eq!(one.len(), 1, "{one:?}");
    assert!(one[0].contains(r#""crs" given with a GeoTIFF member isn't applied to it"#), "{one:?}");
    let two = said(json!({"x": "lon", "y": "lat", "crs": " "}));
    assert!(two[0].contains(r#""x", "y" given with a GeoTIFF member aren't applied"#), "{two:?}");
    // A tab is a delimiter given, though it trims to nothing.
    let tab = said(json!({"delimiter": "\t"}));
    assert!(tab.len() == 1 && tab[0].contains(r#""delimiter" given with a GeoTIFF member isn't applied"#), "{tab:?}");
    // Nothing given (or blank), nothing said.
    assert!(said(json!({"crs": "", "delimiter": null})).is_empty());
}

#[test]
fn a_member_that_is_not_there_names_the_geotiff_members() {
    let data = base64::engine::general_purpose::STANDARD.encode(zip());
    let mut s = world();
    let layers = s.map().layers.len();
    let e = s.run("layer.addDataBytes", &json!({"fileName": "t.zip", "data": data, "layer": "d/c.tif"})).unwrap_err();
    assert!(e.contains("no GeoTIFF member 'd/c.tif' (GeoTIFF members: d/a.tif, d/b.tif)"), "{e}");
    assert_eq!(s.map().layers.len(), layers);
}

#[test]
fn a_zip_of_geotiffs_without_layer_says_how_to_pick() {
    let only = rustgis_data::zip::write(&[("a.tif".to_string(), tiff(1.0))]).unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(only);
    let e = world().run("layer.addDataBytes", &json!({"fileName": "t.zip", "data": data})).unwrap_err();
    assert!(e.contains(r#"1 GeoTIFF member not added (a.tif): name one with "layer", such as a.tif"#), "{e}");
}

#[test]
fn a_class_raster_in_a_projected_system_reopens_as_the_file_the_zip_held() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let dir = Dir::new("classes");
    let gt = GeoTransform { origin_x: 500_000.0, origin_y: 5_000_000.0, pixel_width: 30.0, pixel_height: -30.0 };
    let cells: Vec<f32> = (0..12).map(|i| (i % 3) as f32).collect();
    let palette = ColorHint::Palette((0..=255u8).map(|i| [i, 255 - i, 40, 255]).collect());
    let r = Raster::new("c", 4, 3, vec![cells], gt, Crs::Epsg(32633), None, palette, "UInt8").unwrap();
    // `geotiff::write` writes no colour table; the COG writer does.
    let pam = br#"<PAMDataset><PAMRasterBand band="1"><Description>Cover</Description><NoDataValue>0</NoDataValue><CategoryNames><Category>none</Category><Category>wet</Category><Category>dry</Category></CategoryNames></PAMRasterBand></PAMDataset>"#;
    let file = rustgis_data::raster::cogwrite::write(&r, 0).unwrap();
    let zipped = rustgis_data::zip::write(&[("d/c.tif".to_string(), file.clone()), ("d/c.tif.aux.xml".to_string(), pam.to_vec())]).unwrap();
    let mut s = world();
    let data = base64::engine::general_purpose::STANDARD.encode(zipped);
    let added = s.run("layer.addDataBytes", &json!({"fileName": "t.zip", "data": data, "layer": "d/c.tif"})).unwrap();
    let id = added["layer"].as_u64().unwrap() as u32;
    let look = |r: &Raster| (r.transform, r.crs, r.bands[0].data.clone(), r.data_type.clone(), format!("{:?}", r.color));
    let held = |s: &Session, id: u32| s.map().layer(id).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap().clone();
    assert_eq!((held(&s, id).crs, held(&s, id).bands[0].classes.len()), (Crs::Epsg(32633), 3));
    let path = dir.0.join("p.rgis");
    s.run("project.saveAs", &json!({"path": path.display().to_string()})).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
    let reopened = t.map().layers.iter().find(|l| l.name == "c").unwrap().id;
    // The file the zip held: the same pixels, system, place, type and colours.
    let original = geotiff::read(std::io::Cursor::new(file), "c").unwrap();
    assert!(matches!(original.color, ColorHint::Palette(_)), "{:?}", original.color);
    assert_eq!(look(&held(&t, reopened)), look(&original));
}

/// A zip holding a GeoTIFF with a sidecar giving it a scale of 0.1 (stored 28 is 2.8).
fn zip_with_scale() -> Vec<u8> {
    let dir = Dir::new("scale");
    let tif = scaled_tiff(&dir.0, "aeti", [28.0, -9999.0, 46.0, 3.0]);
    let aux = std::fs::read(dir.0.join("aeti.tif.aux.xml")).unwrap();
    rustgis_data::zip::write(&[("d/aeti.tif".to_string(), std::fs::read(tif).unwrap()), ("d/aeti.tif.aux.xml".to_string(), aux)]).unwrap()
}

#[test]
fn a_geotiff_member_has_its_scale_applied_unless_scaled_is_false() {
    let data = base64::engine::general_purpose::STANDARD.encode(zip_with_scale());
    let mut s = world();
    let pixels = |s: &Session, id: u32| {
        let layer = s.map().layer(id).unwrap().raster.as_ref().unwrap();
        (layer.scaled, layer.preview_ok("test fixture").unwrap().bands[0].data.clone())
    };
    let on = s.run("layer.addDataBytes", &json!({"fileName": "t.zip", "data": data, "layer": "d/aeti.tif"})).unwrap();
    assert_eq!(pixels(&s, on["layer"].as_u64().unwrap() as u32), (true, vec![2.8, -9999.0, 4.6, 0.3]));
    let mark = s.notice_mark();
    let off = s
        .run("layer.addDataBytes", &json!({"fileName": "t.zip", "data": data, "layer": "d/aeti.tif", "scaled": false, "name": "stored"}))
        .unwrap();
    assert_eq!(pixels(&s, off["layer"].as_u64().unwrap() as u32), (false, vec![28.0, -9999.0, 46.0, 3.0]));
    let said = s.notices_since(mark);
    assert!(
        said.iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedScale) && n.text.contains("not applied")),
        "{said:?}"
    );
}

#[test]
fn scaled_is_not_said_ignored_for_a_geotiff_member_but_is_for_a_zip_that_adds_no_raster() {
    let ignored = |s: &Session, mark| s.notices_since(mark).iter().filter(|n| n.text.contains("scaled was ignored")).count();
    let dir = Dir::new("ignored");
    let path = dir.0.join("t.zip");
    std::fs::write(&path, zip()).unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(zip());
    let mut s = world();
    // Added by its path, and as bytes.
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": "d/a.tif", "scaled": false})).unwrap();
    assert_eq!(ignored(&s, mark), 0);
    let mark = s.notice_mark();
    s.run("layer.addDataBytes", &json!({"fileName": "t.zip", "data": data, "layer": "d/b.tif", "scaled": false})).unwrap();
    assert_eq!(ignored(&s, mark), 0);
    // A zip that adds no raster says it, by path and as bytes.
    let csv = rustgis_data::zip::write(&[("p.csv".to_string(), b"id,x,y\n1,1,2\n".to_vec())]).unwrap();
    let csv_path = dir.0.join("c.zip");
    std::fs::write(&csv_path, &csv).unwrap();
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": csv_path.display().to_string(), "x": "x", "y": "y", "scaled": false})).unwrap();
    assert_eq!(ignored(&s, mark), 1);
    let mark = s.notice_mark();
    let bytes = base64::engine::general_purpose::STANDARD.encode(&csv);
    s.run("layer.addDataBytes", &json!({"fileName": "c.zip", "data": bytes, "x": "x", "y": "y", "scaled": false})).unwrap();
    assert_eq!(ignored(&s, mark), 1);
}

#[test]
fn non_geotiff_rasters_in_zip_are_reported_via_add_data_and_add_data_bytes() {
    let geojson = br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"id":1},"geometry":{"type":"Point","coordinates":[1.0,2.0]}}]}"#;
    let mixed = rustgis_data::zip::write(&[
        ("pts.geojson".to_string(), geojson.to_vec()),
        ("t.ctl".to_string(), b"DSET ^t.bin\n".to_vec()),
        ("t.bin".to_string(), vec![0u8; 64]),
    ])
    .unwrap();
    let only_asc = rustgis_data::zip::write(&[("grid.asc".to_string(), b"ncols 2\nnrows 2\n".to_vec())]).unwrap();

    let dir = Dir::new("rasters");
    let mixed_path = dir.0.join("mixed.zip");
    let asc_path = dir.0.join("only_asc.zip");
    std::fs::write(&mixed_path, &mixed).unwrap();
    std::fs::write(&asc_path, &only_asc).unwrap();

    // Path route (desktop/CLI/Python)
    let mut s = world();
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": mixed_path.display().to_string()})).unwrap();
    let said = s.notices_since(mark);
    assert!(
        said.iter().any(|n| {
            n.loss() == Some(rustgis_data::loss::LossCode::DroppedFeature)
                && n.text.contains("1 raster member not added (t.ctl): unzip it and add it by itself")
        }),
        "{said:?}"
    );
    let err = s.run("layer.addData", &json!({"path": asc_path.display().to_string()})).unwrap_err();
    assert!(err.contains("1 raster member not added (grid.asc): unzip it and add it by itself"), "{err}");

    // Bytes route (web / upload)
    let mut s = world();
    let mark = s.notice_mark();
    let mixed_b64 = base64::engine::general_purpose::STANDARD.encode(&mixed);
    s.run("layer.addDataBytes", &json!({"fileName": "mixed.zip", "data": mixed_b64})).unwrap();
    let said = s.notices_since(mark);
    assert!(
        said.iter().any(|n| {
            n.loss() == Some(rustgis_data::loss::LossCode::DroppedFeature)
                && n.text.contains("1 raster member not added (t.ctl): unzip it and add it by itself")
        }),
        "{said:?}"
    );
    let asc_b64 = base64::engine::general_purpose::STANDARD.encode(&only_asc);
    let err = s.run("layer.addDataBytes", &json!({"fileName": "only_asc.zip", "data": asc_b64})).unwrap_err();
    assert!(err.contains("1 raster member not added (grid.asc): unzip it and add it by itself"), "{err}");
}
