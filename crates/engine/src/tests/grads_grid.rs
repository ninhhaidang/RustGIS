//! Which variable, level and time of a GrADS file is read: `"variable"` and `"index"` (#3888).
use super::temp_dir::Dir;
use super::*;

/// Two variables, `t` of three levels and `rr` of one, at two times on a 2 × 2 grid.
const CTL: &str = "DSET ^W.bin\nUNDEF -1\nXDEF 2 LINEAR 10 1\nYDEF 2 LINEAR 40 1\nZDEF 3 LEVELS 1000 850 500\n\
    TDEF 2 LINEAR 00Z01JAN2026 1dy\nVARS 2\nt 3 99 temperature\nrr 0 99 rain\nENDVARS\n";

/// Every cell of a grid holds its place: 100 a time, then 0 to 2 for `t`'s levels and 3 for `rr`.
fn cells() -> Vec<u8> {
    let grids = (0..2).flat_map(|time| (0..4).map(move |grid| (time * 100 + grid) as f32));
    grids.flat_map(|v| [v; 4]).flat_map(f32::to_le_bytes).collect()
}

/// The value the layer a command added holds in every cell.
fn held(s: &Session, answer: &Value) -> f32 {
    let l = s.map().layer(answer["layer"].as_u64().unwrap() as u32).unwrap();
    let r = l.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
    let v = r.value(0, 0, 0).unwrap();
    assert!((0..i64::from(r.height)).all(|y| (0..i64::from(r.width)).all(|x| r.value(0, x, y) == Some(v))));
    v
}

fn requires(s: &Session) -> bool {
    let saved = serde_json::to_value(&s.project).unwrap();
    saved["requires"].as_array().is_some_and(|r| r.contains(&json!("grads-grid")))
}

/// The `.aux.xml` beside a descriptor describes the first grid: named or not, that one is read
/// with its scale, and another says it wasn't applied.
#[test]
fn a_sidecar_is_applied_to_the_grid_it_describes() {
    let dir = Dir::new("grads-grid-sidecar");
    let ctl = dir.0.join("W.ctl");
    std::fs::write(&ctl, CTL.replace("t 3 99 temperature\nrr 0 99 rain", "rr 0 99 rain\nt 3 99 temperature")).unwrap();
    std::fs::write(dir.0.join("W.bin"), [10f32; 4 * 8].map(f32::to_le_bytes).concat()).unwrap();
    let sidecar = r#"<PAMDataset><PAMRasterBand band="1"><Description>rain</Description><Scale>0.1</Scale></PAMRasterBand></PAMDataset>"#;
    std::fs::write(dir.0.join("W.ctl.aux.xml"), sidecar).unwrap();
    for (pick, value, unapplied) in [(json!({}), 1.0, 0), (json!({"variable": "rr"}), 1.0, 0), (json!({"variable": "t"}), 10.0, 1)] {
        let mut s = Session::new(Project::default());
        let mark = s.notice_mark();
        let r = s.run("layer.addData", &with(json!({"path": ctl, "scaled": true}), &pick)).unwrap();
        assert!((held(&s, &r) - value).abs() < 1e-5, "{pick}: {}", held(&s, &r));
        let said: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("sidecar wasn't applied")).map(|n| n.loss()).collect();
        assert_eq!(said, vec![Some(rustgis_data::loss::LossCode::DroppedScale); unapplied], "{pick}");
    }
}

/// What is asked, and the value of the grid it names.
fn asked() -> Vec<(Value, f32)> {
    vec![
        (json!({}), 0.0),
        (json!({"variable": " ", "index": {"level": null}}), 0.0),
        (json!({"variable": "rr"}), 3.0),
        (json!({"index": {"level": 2}}), 2.0),
        (json!({"variable": "T", "index": {"level": 1, "time": 1}}), 101.0),
    ]
}

fn with(mut p: Value, more: &Value) -> Value {
    for (k, v) in more.as_object().unwrap() {
        p[k] = v.clone();
    }
    p
}

#[test]
fn a_grid_picked_by_path_is_kept_and_read_again() {
    let dir = Dir::new("grads-grid-path");
    let ctl = dir.0.join("W.ctl");
    std::fs::write(&ctl, CTL).unwrap();
    std::fs::write(dir.0.join("W.bin"), cells()).unwrap();
    for (pick, value) in asked() {
        let p = with(json!({"path": ctl}), &pick);
        let mut s = Session::new(Project::default());
        let r = s.run("layer.addData", &p).unwrap();
        assert_eq!(held(&s, &r), value, "{p}");
        assert_eq!(requires(&s), value != 0.0, "{p}");
        // Read ahead off the window, it is the same grid the command takes.
        let mut app = Session::new(Project::default());
        let ahead = crate::cmd::reads::read_ahead(&mut app, "layer.addData", &p).unwrap();
        assert!(ahead.reads(), "{p}");
        let done = ahead.run(&Default::default()).unwrap();
        let r = crate::cmd::reads::read_land(&mut app, done).unwrap();
        assert_eq!(held(&app, &r), value, "{p}");
        // Opened again, the project reads that grid from the descriptor.
        let saved = serde_json::to_string(&s.project).unwrap();
        let mut again = Session::new(Project::default());
        again.run("project.openText", &json!({"text": saved})).unwrap();
        let id = again.map().layers[0].id;
        assert_eq!(held(&again, &json!({"layer": id})), value, "{p}");
        assert_eq!(requires(&again), value != 0.0, "{p}");
    }
}

#[test]
fn a_grid_picked_by_address_with_a_box_or_a_descriptor_given_is_read() {
    let dir = Dir::new("grads-grid-given");
    let bin = dir.0.join("W.bin");
    std::fs::write(&bin, cells()).unwrap();
    let (base, _) = serve_files(vec![("/w/W.ctl".into(), CTL.as_bytes().to_vec()), ("/w/W.bin".into(), cells())]);
    let (ctl, data) = (format!("{base}/w/W.ctl"), format!("{base}/w/W.bin"));
    let names = ["W", "W", "W rr", "W [level=2]", "W t[level=1,time=1]"];
    for ((pick, value), name) in asked().into_iter().zip(names) {
        for (command, p) in [
            ("layer.addUrl", json!({"url": ctl})),
            ("layer.addUrl", json!({"url": ctl, "bbox": [10.6, 40.6, 11.4, 41.4]})),
            ("layer.addUrl", json!({"url": data, "ctl": CTL})),
            ("layer.addData", json!({"path": bin, "ctl": CTL})),
        ] {
            let p = with(p, &pick);
            let mut s = Session::new(Project::default());
            let r = s.run(command, &p).unwrap_or_else(|e| panic!("{p}: {e}"));
            assert_eq!(held(&s, &r), value, "{p}");
            assert_eq!(s.map().layers[0].name.to_lowercase(), name.to_lowercase(), "{p}");
            s.run(command, &with(p.clone(), &json!({"name": "Mine"}))).unwrap();
            assert!(s.map().layer_by_name("Mine").is_some(), "{p}");
            // Its cells are in the project, which any reader opens.
            assert!(!requires(&s), "{p}");
        }
    }
}

/// The times a data file holds are its own, whatever `TDEF` says: a box of one past `TDEF`'s is
/// read, and one past the file's end is refused, saying why.
#[test]
fn a_box_at_a_time_tdef_gets_wrong_goes_by_the_file() {
    let short = "it may hold fewer times than the descriptor's TDEF gives";
    let cases = [(1, 1, Ok(100.0)), (31, 1, Ok(100.0)), (31, 5, Err(short)), (31, u64::MAX, Err("it has no time 18446744073709551615"))];
    for (tdef, time, value) in cases {
        let ctl = CTL.replace("TDEF 2 ", &format!("TDEF {tdef} "));
        let files = vec![("/w/W.ctl".into(), ctl.into_bytes()), ("/w/W.bin".into(), cells())];
        let (base, _) = serve_ranged_files(files);
        let mut s = Session::new(Project::default());
        let r =
            s.run("layer.addUrl", &json!({"url": format!("{base}/w/W.ctl"), "bbox": [10.6, 40.6, 11.4, 41.4], "index": {"time": time}}));
        match value {
            Ok(value) => assert_eq!(held(&s, &r.unwrap()), value, "TDEF {tdef}"),
            Err(why) => {
                let e = r.unwrap_err().to_string();
                assert!(e.contains(why), "{e}");
            }
        }
    }
}

/// A layer is named by the grid chosen, and isn't taken for a Zarr store's slice.
#[test]
fn a_grid_picked_names_its_layer_and_is_no_zarr_slice() {
    let dir = Dir::new("grads-grid-named");
    let ctl = dir.0.join("W.ctl");
    std::fs::write(&ctl, CTL).unwrap();
    std::fs::write(dir.0.join("W.bin"), cells()).unwrap();
    let mut s = Session::new(Project::default());
    for (pick, name) in [
        (json!({}), "W"),
        (json!({"variable": "RR"}), "W rr"),
        (json!({"index": {"time": 1}}), "W [time=1]"),
        (json!({"variable": "t", "index": {"level": 2, "time": 1}}), "W t[level=2,time=1]"),
    ] {
        let r = s.run("layer.addData", &with(json!({"path": ctl}), &pick)).unwrap();
        let l = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap();
        assert_eq!(l.name, name);
        assert!(!l.raster.as_ref().unwrap().is_zarr(), "{name}");
        let e = s.run("cube.reduce", &json!({"layer": name, "stat": "mean"})).unwrap_err().to_string();
        assert!(e.contains(&format!("{name} has 1 band(s)")), "{e}");
        let e = s.run("zarr.series", &json!({"layer": name, "lon": 10.0, "lat": 40.0})).unwrap_err().to_string();
        assert!(e.contains(&format!("{name} isn't a Zarr layer")), "{e}");
    }
}

/// The app's own download of an address lands with the grid it read off the window.
#[test]
fn a_download_read_ahead_is_taken_for_the_grid_it_read() {
    let pack = rustgis_data::raster::grads::pack(cells(), CTL.as_bytes()).unwrap();
    for (pick, value) in asked() {
        let grads = crate::cmd::raster::grads_read(&pick).unwrap();
        let read = crate::cmd::raster::read_grads_pack("W.ctl", &pack, &grads).unwrap();
        assert_eq!(read.value(0, 0, 0), Some(value), "{pick}");
        let given = crate::cmd::raster::read_download_given("W.bin", &cells(), &with(json!({"ctl": CTL}), &pick)).unwrap().unwrap();
        let crate::cmd::raster::DownloadRead::Written(r, _) = given else { panic!("not a grid") };
        assert_eq!(r.value(0, 0, 0), Some(value), "{pick}");
        // One read for a grid isn't taken for an add asked with another.
        for read_for in [&pick, &json!({"variable": "t", "index": {"level": 1}})] {
            let url = "https://example.com/w/W.ctl";
            let (name, ..) = crate::cmd::raster::download_page(url, read_for, &pack).unwrap();
            let grads = crate::cmd::raster::grads_read(read_for).unwrap();
            let bytes = std::sync::Arc::new(pack.clone());
            let page = crate::cmd::raster::read_download_shared_page(&name, bytes, None, true, false, None, &grads).unwrap();
            let mut s = Session::new(Project::default());
            let id = s.download_started();
            assert!(s.download_landed_page(id, pack.clone(), name, read_for, page));
            let r = s.run("layer.addDownload", &with(json!({"id": id, "url": url}), &pick)).unwrap();
            assert_eq!(held(&s, &r), value, "{pick}, read for {read_for}");
        }
    }
}

#[test]
fn a_grid_that_isnt_there_is_refused_and_a_pick_for_another_file_said_ignored() {
    let dir = Dir::new("grads-grid-refused");
    let ctl = dir.0.join("W.ctl");
    std::fs::write(&ctl, CTL).unwrap();
    std::fs::write(dir.0.join("W.bin"), cells()).unwrap();
    let mut s = Session::new(Project::default());
    for (pick, why) in [
        (json!({"variable": "wind"}), "it has no variable wind: it has t, rr"),
        (json!({"index": {"level": 3}}), "it has no level 3: t has 3 levels, 0 to 2"),
        (json!({"index": {"time": 2}}), "it has no time 2: its data file has 2 times, 0 to 1"),
        (json!({"variable": 3}), crate::cmd::raster::GRADS_VARIABLE_TAKES),
        (json!({"index": 2}), crate::cmd::raster::GRADS_INDEX_TAKES),
        (json!({"index": {"level": -1}}), crate::cmd::raster::GRADS_INDEX_TAKES),
        (json!({"index": {"member": 1}}), crate::cmd::raster::GRADS_INDEX_TAKES),
    ] {
        let e = s.run("layer.addData", &with(json!({"path": ctl}), &pick)).unwrap_err();
        assert!(e.ends_with(why), "{pick}: {e}");
    }
    assert!(s.map().layers.is_empty(), "nothing added");
    let grid = dir.0.join("grid.asc");
    std::fs::write(&grid, "ncols 2\nnrows 1\nxllcorner 0\nyllcorner 0\ncellsize 1\n1 2\n").unwrap();
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": grid, "variable": "rr", "index": {"level": 1}})).unwrap();
    let said = s.notices_since(mark).iter().filter(|n| n.text.contains(crate::cmd::raster::GRADS_PICK_IGNORED)).count();
    assert_eq!(said, 1);
}

/// Repaired to another descriptor a layer reads the same grid of it; to another kind of file, it
/// keeps no choice.
#[test]
fn a_repaired_layer_keeps_its_choice_for_another_descriptor_only() {
    let dir = Dir::new("grads-grid-repair");
    for name in ["W.ctl", "V.ctl"] {
        std::fs::write(dir.0.join(name), CTL).unwrap();
    }
    std::fs::write(dir.0.join("W.bin"), cells()).unwrap();
    let grid = dir.0.join("grid.asc");
    std::fs::write(&grid, "ncols 2\nnrows 1\nxllcorner 0\nyllcorner 0\ncellsize 1\n7 7\n").unwrap();
    let mut s = Session::new(Project::default());
    let r = s.run("layer.addData", &json!({"path": dir.0.join("W.ctl"), "index": {"time": 1}})).unwrap();
    for (path, value, kept) in [(dir.0.join("V.ctl"), 100.0, Some("grads:[time=1]")), (grid, 7.0, None)] {
        s.run("layer.repairSource", &json!({"layer": r["layer"], "path": path})).unwrap();
        assert_eq!(held(&s, &r), value);
        assert_eq!(s.map().layers[0].raster.as_ref().unwrap().subdataset.as_deref(), kept);
    }
    // Nor does what another kind of file was chosen by choose a grid.
    s.map_mut().layers[0].raster.as_mut().unwrap().subdataset = Some("2".into());
    s.run("layer.repairSource", &json!({"layer": r["layer"], "path": dir.0.join("W.ctl")})).unwrap();
    assert_eq!(held(&s, &r), 0.0);
    assert_eq!(s.map().layers[0].raster.as_ref().unwrap().subdataset, None);
}

/// A repair can name the grid, as the layer keeps it or without its mark.
#[test]
fn a_repair_names_the_grid_to_read() {
    let dir = Dir::new("grads-grid-repair-named");
    std::fs::write(dir.0.join("W.ctl"), CTL).unwrap();
    std::fs::write(dir.0.join("W.bin"), cells()).unwrap();
    let mut s = Session::new(Project::default());
    let r = s.run("layer.addData", &json!({"path": dir.0.join("W.ctl")})).unwrap();
    for table in ["rr[time=1]", "grads:rr[time=1]"] {
        let repaired = s.run("layer.repairSource", &json!({"layer": r["layer"], "path": dir.0.join("W.ctl"), "table": table})).unwrap();
        assert_eq!(repaired["table"], "grads:rr[time=1]");
        assert_eq!(held(&s, &r), 103.0, "{table}");
    }
}

/// A Zarr store's folder can be named `.ctl`: its slice is no GrADS grid, is read again as the
/// slice it was, and its project opens in a version that doesn't know `grads-grid`.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_zarr_slice_from_a_folder_named_ctl_stays_a_zarr_slice() {
    let _cache = zarr_cache_lock();
    let (dir, path) = zarr_store_over_time("named-ctl");
    let _gone = Dir(dir.clone());
    let stores = ["model.ctl", "moved.ctl"].map(|name| dir.join(name));
    std::fs::rename(&path, &stores[0]).unwrap();
    let mut s = Session::new(Project::default());
    let r = s.run("layer.addZarr", &json!({"path": stores[0], "variable": "t", "index": {"time": 1}})).unwrap();
    let id = r["layer"].as_u64().unwrap() as u32;
    let check = |s: &mut Session, id: u32| {
        let rl = s.map().layer(id).unwrap().raster.as_ref().unwrap();
        assert!(rl.is_zarr() && !rl.is_grads_pick());
        assert_eq!(rl.subdataset.as_deref(), Some("t[time=1]"));
        // The second month's cells are 100 to 111.
        assert!(rl.preview_ok("test fixture").unwrap().value(0, 0, 0).is_some_and(|v| (100.0..112.0).contains(&v)));
        assert!(!requires(s));
        s.run("zarr.series", &json!({"layer": id, "lon": 1.0, "lat": 30.0})).unwrap();
    };
    check(&mut s, id);
    std::fs::rename(&stores[0], &stores[1]).unwrap();
    s.run("layer.repairSource", &json!({"layer": id, "path": stores[1]})).unwrap();
    check(&mut s, id);
    let saved = serde_json::to_string(&s.project).unwrap();
    let mut again = Session::new(Project::default());
    again.run("project.openText", &json!({"text": saved})).unwrap();
    let id = again.map().layers[0].id;
    check(&mut again, id);
    // Add Data takes it for the store it is too, on the read thread and in the command: the variable
    // is `"layer"`'s, and what chooses a GrADS grid is said ignored.
    let p = json!({"path": stores[1], "layer": "t", "variable": "rr", "index": {"time": 1}, "undef": false});
    assert!(crate::cmd::layer::add_data_ahead(&p, false).is_none());
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    let r = s.run("layer.addData", &p).unwrap();
    let rl = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap().raster.as_ref().unwrap();
    // The variable whole, whose first month's cells are 0 to 11.
    assert_eq!(rl.subdataset.as_deref(), Some("t"));
    assert!(rl.preview_ok("test fixture").unwrap().value(0, 0, 0).is_some_and(|v| (0.0..12.0).contains(&v)));
    assert!(!requires(&s));
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    for ignored in [crate::cmd::raster::GRADS_PICK_IGNORED, crate::cmd::raster::GRADS_UNDEF_IGNORED] {
        assert_eq!(said.iter().filter(|n| *n == ignored).count(), 1, "{said:?}");
    }
}

/// A GeoPackage's raster table can be named as a GrADS choice is kept (`grads:rain`): it stays that
/// table when the project is saved and when the file is repaired by its path alone, and asks for
/// nothing of a version that doesn't know `grads-grid`.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_geopackage_table_named_as_a_grads_choice_stays_a_table() {
    let dir = Dir::new("grads-grid-gpkg");
    let paths = ["rain.gpkg", "moved.gpkg"].map(|name| dir.0.join(name));
    let conn = rusqlite::Connection::open(&paths[0]).unwrap();
    for (table, value) in [("dem", 1.0f32), ("grads:rain", 7.0)] {
        add_gpkg_raster_table(&conn, table, Some(("float", 1.0, 0.0, None)), &minimal_f32_tiff(4, 4, &[value; 16]));
    }
    drop(conn);
    let mut s = Session::new(Project::default());
    let r = s.run("layer.addData", &json!({"path": paths[0], "layer": "grads:rain"})).unwrap();
    assert_eq!(held(&s, &r), 7.0);
    assert!(!requires(&s));
    std::fs::rename(&paths[0], &paths[1]).unwrap();
    let repaired = s.run("layer.repairSource", &json!({"layer": r["layer"], "path": paths[1]})).unwrap();
    assert_eq!(repaired["table"], "grads:rain");
    assert_eq!(held(&s, &r), 7.0);
    assert!(!requires(&s));
}

/// The saved project of `schema/fixtures/grads_grid.rgis` reads the grid its layer keeps.
#[test]
fn the_grads_grid_fixture_reads_the_grid_it_keeps() {
    let dir = Dir::new("grads-grid-fixture");
    let ctl = dir.0.join("W.ctl");
    std::fs::write(&ctl, CTL).unwrap();
    std::fs::write(dir.0.join("W.bin"), cells()).unwrap();
    let fixture = include_str!("../../../../schema/fixtures/grads_grid.rgis");
    let text = fixture.replace("\"path\":\"W.ctl\"", &format!("\"path\":{}", json!(ctl)));
    assert_ne!(text, fixture, "the fixture names W.ctl");
    let mut s = Session::new(Project::default());
    s.run("project.openText", &json!({"text": text})).unwrap();
    let id = s.map().layers[0].id;
    assert_eq!(held(&s, &json!({"layer": id})), 101.0);
    assert!(requires(&s));
}
