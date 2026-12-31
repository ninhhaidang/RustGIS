//! GrADS descriptors (`.ctl`) and their data files, added by path (#3888).
use super::*;

/// INPE's Hidroestimador descriptor on a 4 × 3 grid, its data file stored north first.
const RAIN: &str = "DSET ^rain.bin\nOPTIONS yrev\nUNDEF 0\nXDEF 4 LINEAR 278.00 0.5\nYDEF 3 LINEAR -44.95 0.25\n\
    ZDEF 01 LEVELS 1\nTDEF 31 LINEAR 23:59Z06Dec2026 1dy\nVARS 1\nrr 0 -1,40,2,1 Instantaneous rainfall(x10)\nENDVARS\n";

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_grads_descriptor_is_added_by_path_and_reopens() {
    let dir = std::env::temp_dir().join(format!("rustgis-grads-add-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let ctl = dir.join("S11166352.ctl");
    std::fs::write(&ctl, RAIN).unwrap();
    let cells: [u16; 12] = [0, 603, 0, 1, 2, 0, 0, 9, 0, 0, 7, 0];
    std::fs::write(dir.join("rain.bin"), cells.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()).unwrap();

    let mut s = crate::common::new_session(Project::default());
    let result = s.run("layer.addData", &json!({"path": ctl, "layer": "rr"})).unwrap();
    let layer = s.map().layer(result["layer"].as_u64().unwrap() as u32).unwrap();
    let r = layer.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
    assert_eq!((r.width, r.height, r.value(0, 1, 0)), (4, 3, Some(603.0)));
    let e = r.extent();
    assert!((e.min_x - -82.25).abs() < 1e-9 && (e.max_x - -80.25).abs() < 1e-9, "{e:?}");
    let said = |s: &Session, text: &str| s.notices.iter().filter(|n| n.text.ends_with(text)).count();
    assert_eq!(said(&s, "7 of its 12 cells are UNDEF (0), read as no data"), 1, "{:?}", s.notices);
    assert_eq!(said(&s, "TDEF gives 31 times, but the data file holds 1 time"), 1, "{:?}", s.notices);
    assert_eq!(
        said(&s, "the \"layer\" given is ignored: a GrADS descriptor's grid is chosen with \"variable\" and \"index\""),
        1,
        "{:?}",
        s.notices
    );

    // Saved and opened again, it is read from its descriptor again.
    let saved = serde_json::to_string(&s.project).unwrap();
    let mut t = crate::common::new_session(Project::default());
    t.run("project.openText", &json!({"text": saved})).unwrap();
    let again = t.map().layer_by_name("S11166352").and_then(|l| l.raster.as_ref()).and_then(|r| r.preview_ok("test fixture")).unwrap();
    assert_eq!(again.value(0, 2, 2), Some(7.0));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_grads_descriptor_alone_is_refused_as_an_upload() {
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(RAIN);
    let e = crate::common::new_session(Project::default())
        .run("layer.addDataBytes", &json!({"fileName": "rain.ctl", "data": data}))
        .unwrap_err()
        .to_string();
    assert!(e.contains(rustgis_data::raster::grads::NEEDS_ITS_DATA), "{e}");
}

/// A folder holding the Hidroestimador's descriptor (`S11166352.ctl`), its data file, 7 of whose
/// 12 cells are UNDEF (0), and an ASCII grid, for the `"undef"` tests (#3888).
fn rain_folder(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rustgis-grads-undef-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("S11166352.ctl"), RAIN).unwrap();
    let cells: [u16; 12] = [0, 603, 0, 1, 2, 0, 0, 9, 0, 0, 7, 0];
    std::fs::write(dir.join("rain.bin"), cells.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
    std::fs::write(dir.join("grid.asc"), "ncols 2\nnrows 1\nxllcorner 0\nyllcorner 0\ncellsize 1\nNODATA_value -9999\n0 -9999\n").unwrap();
    dir
}

/// How many notices end with `text`.
fn ending(s: &Session, text: &str) -> usize {
    s.notices.iter().filter(|n| n.text.ends_with(text)).count()
}

/// `"undef": false` keeps the cells equal to UNDEF as values: the grid has no no-data value, the
/// count says they are kept, and the layer keeps the choice, so the project reopens them so and
/// needs a reader that knows it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn undef_false_keeps_a_descriptors_undef_cells_as_values_and_reopens_so() {
    let dir = rain_folder("kept");
    let mut s = crate::common::new_session(Project::default());
    let result = s.run("layer.addData", &json!({"path": dir.join("S11166352.ctl"), "undef": false})).unwrap();
    let layer = s.map().layer(result["layer"].as_u64().unwrap() as u32).unwrap().raster.as_ref().unwrap();
    let r = layer.preview_ok("test fixture").unwrap();
    assert_eq!((r.nodata, r.value(0, 0, 0), r.value(0, 1, 0)), (None, Some(0.0), Some(603.0)));
    let st = &r.bands[0].stats;
    assert_eq!((st.count, st.min, st.max, st.no_value), (12, 0.0, 603.0, 0), "the kept cells are counted");
    assert!(layer.undef_kept);
    assert_eq!(ending(&s, "7 of its 12 cells are UNDEF (0), kept as values"), 1, "{:?}", s.notices);
    assert_eq!(ending(&s, "read as no data"), 0, "{:?}", s.notices);
    assert!(!s.notices.iter().any(|n| n.text.contains("'undef'")), "{:?}", s.notices);

    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(saved["requires"].as_array().unwrap().contains(&json!("grads-undef-kept")), "{saved}");
    let mut t = crate::common::new_session(Project::default());
    t.run("project.openText", &json!({"text": saved.to_string()})).unwrap();
    let again = t.map().layer_by_name("S11166352").and_then(|l| l.raster.as_ref()).unwrap();
    let r = again.preview_ok("test fixture").unwrap();
    assert_eq!((again.undef_kept, r.nodata, r.value(0, 0, 0)), (true, None, Some(0.0)));
    let st = &r.bands[0].stats;
    assert_eq!((st.count, st.min, st.no_value), (12, 0.0, 0), "counted again as reopened");
    assert!(r.lost.texts().any(|t| t == "7 of its 12 cells are UNDEF (0), kept as values"), "{:?}", r.lost.texts().collect::<Vec<_>>());

    // A Reload that fails keeps the choice; one of a descriptor that now has nothing to keep (its
    // UNDEF NaN) drops it, and the project no longer requires a reader that knows it.
    fn kept(t: &mut Session) -> &mut rustgis_engine::map::raster::RasterLayer {
        t.project.maps[0].layers.iter_mut().find(|l| l.name == "S11166352").and_then(|l| l.raster.as_mut()).unwrap()
    }
    std::fs::rename(dir.join("rain.bin"), dir.join("away.bin")).unwrap();
    assert!(kept(&mut t).reload().is_err());
    assert!(kept(&mut t).undef_kept, "kept as the read failed");
    std::fs::rename(dir.join("away.bin"), dir.join("rain.bin")).unwrap();
    std::fs::write(dir.join("S11166352.ctl"), RAIN.replace("UNDEF 0", "UNDEF NaN")).unwrap();
    // Reopening the saved project against the changed descriptor drops the choice and requirement too.
    let mut reopened = crate::common::new_session(Project::default());
    reopened.run("project.openText", &json!({"text": saved.to_string()})).unwrap();
    let reopened_layer = reopened.map().layer_by_name("S11166352").and_then(|l| l.raster.as_ref()).unwrap();
    assert!(!reopened_layer.undef_kept, "reopened with nothing kept");
    let resaved = serde_json::to_value(&reopened.project).unwrap();
    assert!(!resaved["requires"].as_array().is_some_and(|r| r.contains(&json!("grads-undef-kept"))), "{resaved}");
    kept(&mut t).reload().unwrap();
    assert!(!kept(&mut t).undef_kept, "nothing kept");
    let saved = serde_json::to_value(&t.project).unwrap();
    assert!(!saved["requires"].as_array().is_some_and(|r| r.contains(&json!("grads-undef-kept"))), "{saved}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The saved project of `schema/fixtures/grads_undef_kept.rgis` (a layer saved with `undef_kept`)
/// opened against its descriptor: one with UNDEF cells keeps them as values and the choice; one
/// with none since keeps its no-data value, drops the choice, and saved again no longer requires a
/// reader that knows it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_undef_kept_fixture_reopens_kept_or_drops_the_choice_with_nothing_to_keep() {
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema/fixtures/grads_undef_kept.rgis");
    let fixture = std::fs::read_to_string(fixture).unwrap();
    let dir = rain_folder("fixture");
    std::fs::write(dir.join("S1.ctl"), RAIN).unwrap();
    std::fs::write(dir.join("dry.ctl"), RAIN.replace("^rain.bin", "^dry.bin")).unwrap();
    std::fs::write(dir.join("dry.bin"), [5u16; 12].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
    for (ctl, kept, nodata) in [("S1.ctl", true, None), ("dry.ctl", false, Some(0.0))] {
        let path = dir.join(ctl).display().to_string();
        let text = fixture.replace("\"path\":\"S1.ctl\"", &format!("\"path\":{}", json!(path)));
        assert_ne!(text, fixture, "the fixture names S1.ctl");
        let mut t = crate::common::new_session(Project::default());
        t.run("project.openText", &json!({"text": text})).unwrap();
        let layer = t.map().layer_by_name("S1").and_then(|l| l.raster.as_ref()).unwrap();
        assert_eq!((layer.undef_kept, layer.preview_ok("test fixture").unwrap().nodata), (kept, nodata), "{ctl}");
        let saved = serde_json::to_value(&t.project).unwrap();
        let requires = saved["requires"].as_array().is_some_and(|r| r.contains(&json!("grads-undef-kept")));
        assert_eq!(requires, kept, "{ctl}: {saved}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// `"undef"` left out, `true` or `null` reads the cells equal to UNDEF as no data, as before, and
/// saves nothing more.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn undef_true_null_or_left_out_reads_undef_cells_as_no_data() {
    let dir = rain_folder("default");
    let ctl = dir.join("S11166352.ctl");
    for p in [json!({"path": ctl}), json!({"path": ctl, "undef": true}), json!({"path": ctl, "undef": null})] {
        let mut s = crate::common::new_session(Project::default());
        let result = s.run("layer.addData", &p).unwrap();
        let layer = s.map().layer(result["layer"].as_u64().unwrap() as u32).unwrap().raster.as_ref().unwrap();
        let r = layer.preview_ok("test fixture").unwrap();
        assert_eq!((layer.undef_kept, r.nodata, r.value(0, 0, 0)), (false, Some(0.0), None), "{p}");
        let st = &r.bands[0].stats;
        assert_eq!((st.count, st.min, st.max, st.no_value), (5, 1.0, 603.0, 7), "{p}");
        assert_eq!(ending(&s, "7 of its 12 cells are UNDEF (0), read as no data"), 1, "{p}: {:?}", s.notices);
        assert_eq!(ending(&s, "kept as values"), 0, "{p}: {:?}", s.notices);
        assert!(!s.notices.iter().any(|n| n.text.contains("undef")), "{p}: {:?}", s.notices);
        let saved = serde_json::to_value(&s.project).unwrap();
        assert!(!saved["requires"].as_array().is_some_and(|r| r.contains(&json!("grads-undef-kept"))), "{saved}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// `"undef"` of another type is refused, naming what it takes, and nothing is added; given for a
/// file that isn't a GrADS descriptor, it is said to be ignored, once.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn undef_of_another_type_is_refused_and_said_ignored_for_other_files() {
    let dir = rain_folder("refused");
    let ctl = dir.join("S11166352.ctl");
    for v in [json!("maybe"), json!(2), json!([false]), json!({})] {
        let mut s = crate::common::new_session(Project::default());
        let layers = s.map().layers.len();
        let e = s.run("layer.addData", &json!({"path": ctl, "undef": v})).unwrap_err().to_string();
        assert_eq!(e, "\"undef\" must be true or false", "{v}");
        assert_eq!(s.map().layers.len(), layers, "{v}");
    }
    // A NaN UNDEF gives no no-data value to take: the layer keeps no choice and requires nothing.
    std::fs::write(
        dir.join("nan.ctl"),
        "DSET ^nan.bin\nUNDEF NaN\nXDEF 1 LINEAR 0 1\nYDEF 1 LINEAR 0 1\nZDEF 1 LINEAR 1 1\nTDEF 1 LINEAR 00Z01JAN2000 1hr\nVARS 1\nv 0 99 v\nENDVARS\n",
    )
    .unwrap();
    std::fs::write(dir.join("nan.bin"), f32::NAN.to_le_bytes()).unwrap();
    let mut s = crate::common::new_session(Project::default());
    let result = s.run("layer.addData", &json!({"path": dir.join("nan.ctl"), "undef": false})).unwrap();
    assert!(!s.map().layer(result["layer"].as_u64().unwrap() as u32).unwrap().raster.as_ref().unwrap().undef_kept);
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(!saved["requires"].as_array().is_some_and(|r| r.contains(&json!("grads-undef-kept"))), "{saved}");
    // A finite UNDEF no cell equals: nothing to keep, so no choice and nothing required.
    std::fs::write(dir.join("dry.ctl"), RAIN.replace("^rain.bin", "^dry.bin")).unwrap();
    std::fs::write(dir.join("dry.bin"), [5u16; 12].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
    let mut s = crate::common::new_session(Project::default());
    let result = s.run("layer.addData", &json!({"path": dir.join("dry.ctl"), "undef": false})).unwrap();
    let layer = s.map().layer(result["layer"].as_u64().unwrap() as u32).unwrap().raster.as_ref().unwrap();
    assert_eq!((layer.undef_kept, layer.preview_ok("test fixture").unwrap().nodata), (false, Some(0.0)));
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(!saved["requires"].as_array().is_some_and(|r| r.contains(&json!("grads-undef-kept"))), "{saved}");
    let ignored = "the \"undef\" given is ignored: only a GrADS descriptor (.ctl) has an UNDEF value";
    let mut s = crate::common::new_session(Project::default());
    let result = s.run("layer.addData", &json!({"path": dir.join("grid.asc"), "undef": false})).unwrap();
    let r = s
        .map()
        .layer(result["layer"].as_u64().unwrap() as u32)
        .unwrap()
        .raster
        .as_ref()
        .unwrap()
        .preview_ok("test fixture")
        .cloned()
        .unwrap();
    assert_eq!(r.nodata, Some(-9999.0));
    assert_eq!(s.notices.iter().filter(|n| n.text == ignored).count(), 1, "{:?}", s.notices);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A data file on this computer with its descriptor given as text (`"ctl"`): read as its `.ctl`
/// reads it, its `DSET` set aside and said, and kept as a GeoTIFF, so the project reopens with the
/// file gone. `"ctl"` for the `.ctl` itself, or for a file of another format, is refused.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_grads_data_file_by_path_is_read_with_the_descriptor_given_and_reopens() {
    let dir = rain_folder("ctl-text");
    let mut s = crate::common::new_session(Project::default());
    let own = s.run("layer.addData", &json!({"path": dir.join("S11166352.ctl")})).unwrap();
    let given = s.run("layer.addData", &json!({"path": dir.join("rain.bin"), "ctl": RAIN, "name": "given"})).unwrap();
    let grid = |s: &Session, r: &Value| {
        s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap()
    };
    let bits = |r: &rustgis_data::raster::Raster| r.bands[0].data.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
    let (a, b) = (grid(&s, &own), grid(&s, &given));
    assert_eq!((b.width, b.height, b.nodata, b.transform, bits(&b)), (a.width, a.height, a.nodata, a.transform, bits(&a)));
    assert_eq!(
        ending(&s, "the GrADS descriptor given (\"ctl\") is read with this data file, its DSET ^rain.bin set aside"),
        1,
        "{:?}",
        s.notices
    );
    assert_eq!(
        ending(
            &s,
            "the grid read is kept in the project as a GeoTIFF; the data file and the descriptor given (\"ctl\") aren't kept, so they aren't read again"
        ),
        1,
        "{:?}",
        s.notices
    );

    // A `.grd` is GrADS's as often as a grid GDAL reads: read with the text.
    std::fs::copy(dir.join("rain.bin"), dir.join("rain.grd")).unwrap();
    // Nothing was said ignored so far; what the read has no use for is said once, by name.
    let unapplied = "given aren't applied: a GrADS data file is read whole with the descriptor given (\"ctl\")";
    assert_eq!(s.notices.iter().filter(|n| n.text.contains(unapplied)).count(), 0, "{:?}", s.notices);
    let extras = json!({"path": dir.join("rain.grd"), "ctl": RAIN, "layer": "rr", "crs": "EPSG:3857", "x": "lon", "y": "lat", "wkt": " "});
    let grd = s.run("layer.addData", &extras).unwrap();
    assert_eq!(bits(&grid(&s, &grd)), bits(&a));
    assert_eq!(ending(&s, &format!("{}: \"x\", \"y\" {unapplied}", dir.join("rain.grd").display())), 1, "{:?}", s.notices);
    assert_eq!(
        ending(
            &s,
            "the \"layer\" and \"crs\" given are ignored: a GrADS descriptor's grid is chosen with \"variable\" and \"index\", and a GrADS grid is read as WGS 84 longitude/latitude"
        ),
        1,
        "{:?}",
        s.notices
    );
    // A null "ctl" is none: the .ctl is read as itself.
    s.run("layer.addData", &json!({"path": dir.join("S11166352.ctl"), "ctl": null})).unwrap();
    // "undef": false keeps the UNDEF cells as values in the GeoTIFF kept: no no-data value, and no
    // choice for the layer to keep, so the project needs no reader that knows one.
    let kept = s.run("layer.addData", &json!({"path": dir.join("rain.bin"), "ctl": RAIN, "undef": false, "name": "kept"})).unwrap();
    let k = grid(&s, &kept);
    assert_eq!((k.nodata, k.value(0, 0, 0), k.value(0, 1, 0)), (None, Some(0.0), Some(603.0)));
    assert!(!s.map().layer_by_name("kept").unwrap().raster.as_ref().unwrap().undef_kept);
    let value = serde_json::to_value(&s.project).unwrap();
    assert!(!value["requires"].as_array().is_some_and(|r| r.contains(&json!("grads-undef-kept"))), "{value}");

    let saved = serde_json::to_string(&s.project).unwrap();
    std::fs::remove_file(dir.join("rain.bin")).unwrap();
    let mut t = crate::common::new_session(Project::default());
    t.run("project.openText", &json!({"text": saved})).unwrap();
    let again = t.map().layer_by_name("given").and_then(|l| l.raster.as_ref()).and_then(|r| r.preview_ok("test fixture").cloned()).unwrap();
    assert_eq!(bits(&again), bits(&a));
    let kept_again =
        t.map().layer_by_name("kept").and_then(|l| l.raster.as_ref()).and_then(|r| r.preview_ok("test fixture").cloned()).unwrap();
    assert_eq!((kept_again.nodata, kept_again.value(0, 0, 0)), (None, Some(0.0)));

    let reads = "\"ctl\" reads a GrADS data file (.bin, .dat, .grd…) whole with the descriptor given";
    for (file, want) in [
        ("S11166352.ctl", format!("{reads}, and this names a .ctl file, which names its own data file: leave out \"ctl\"")),
        ("grid.asc", format!("{reads}, and this names a .asc file: leave out \"ctl\"")),
        ("rain.nc", format!("{reads}, and this names a .nc file: leave out \"ctl\"")),
        ("pack.ppkx", format!("{reads}, and this names a .ppkx file: leave out \"ctl\"")),
        ("data.duckdb", format!("{reads}, and this names a .duckdb file: leave out \"ctl\"")),
        ("rain/hdr.adf", format!("{reads}, and this names a .adf file: leave out \"ctl\"")),
    ] {
        let e = s.run("layer.addData", &json!({"path": dir.join(file), "ctl": RAIN})).unwrap_err().to_string();
        assert_eq!(e, want);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A QGIS style beside a GrADS data file read with the descriptor given (`"ctl"`) is applied to
/// its grid as Add Data applies one beside any file, and nothing says the style was left out.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_qgis_style_beside_a_grads_data_file_read_with_ctl_is_applied() {
    let dir = rain_folder("ctl-qml");
    let qml = r#"<qgis version="4.2.3" layerType="Raster"><pipe><rasterrenderer type="singlebandgray" grayBand="1"/></pipe><layerOpacity>0.25</layerOpacity></qgis>"#;
    std::fs::write(dir.join("rain.qml"), qml).unwrap();
    // Left out (the default) or asked for, the style is applied and isn't said ignored.
    for p in [
        json!({"path": dir.join("rain.bin"), "ctl": RAIN, "name": "styled"}),
        json!({"path": dir.join("rain.bin"), "ctl": RAIN, "name": "styled", "qgisStyle": true}),
    ] {
        let mut s = crate::common::new_session(Project::default());
        let r = s.run("layer.addData", &p).unwrap();
        assert_eq!(r["qgisStyle"]["file"], dir.join("rain.qml").to_str().unwrap(), "{r}");
        assert_eq!(s.map().layer_by_name("styled").unwrap().transparency, 75.0);
        assert!(s.notices.iter().all(|n| !n.text.contains("qgisStyle")), "{:?}", s.notices);
    }
    std::fs::remove_dir_all(dir).unwrap();
}
