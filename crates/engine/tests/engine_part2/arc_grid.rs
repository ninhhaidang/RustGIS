//! Arc/Info binary grids (a folder of `.adf` files), added by path (#4633).
use super::*;

/// A 4 × 2 grid of one 4 × 2 block (half-degree cells from 10°E, 40°N), the block a run-length
/// one (type 0xDF, minimum 9): three 9s, three no-data cells, two 9s.
#[cfg(not(target_arch = "wasm32"))]
fn write_grid(dir: &std::path::Path) {
    let mut hdr = vec![0u8; 308];
    hdr[..8].copy_from_slice(b"GRID1.2\0");
    hdr[16..20].copy_from_slice(&1i32.to_be_bytes());
    hdr[256..264].copy_from_slice(&0.5f64.to_be_bytes());
    hdr[264..272].copy_from_slice(&0.5f64.to_be_bytes());
    for (at, v) in [(288, 1i32), (292, 1), (296, 4), (304, 2)] {
        hdr[at..at + 4].copy_from_slice(&v.to_be_bytes());
    }
    std::fs::write(dir.join("hdr.adf"), hdr).unwrap();
    let bounds: Vec<u8> = [10.0f64, 40.0, 12.0, 41.0].iter().flat_map(|v| v.to_be_bytes()).collect();
    std::fs::write(dir.join("dblbnd.adf"), bounds).unwrap();
    // The block: its length in 16-bit words, then the type (0xDF), the minimum's length (1) and the
    // minimum (9), then the runs, padded to whole words.
    let payload = [0xDFu8, 1, 9, 3, 253, 2, 0, 0];
    let mut block = ((payload.len() / 2) as u16).to_be_bytes().to_vec();
    block.extend_from_slice(&payload);
    let mut data = vec![0u8; 100];
    data.extend_from_slice(&block);
    std::fs::write(dir.join("w001001.adf"), data).unwrap();
    let mut index = vec![0u8; 100];
    index[..6].copy_from_slice(&[0, 0, 0x27, 0x0A, 0xFF, 0xFF]);
    index[24..28].copy_from_slice(&(108i32 / 2).to_be_bytes());
    index.extend_from_slice(&50u32.to_be_bytes());
    index.extend_from_slice(&((payload.len() / 2) as u32).to_be_bytes());
    std::fs::write(dir.join("w001001x.adf"), index).unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_arc_info_grid_folder_is_added_by_path_and_reopens() {
    /// The test's folder, removed when the test ends, passing or not.
    struct Root(std::path::PathBuf);
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root = std::env::temp_dir().join(format!("rustgis-aig-add-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let _cleanup = Root(root.clone());
    let dir = root.join("koppen");
    std::fs::create_dir_all(&dir).unwrap();
    write_grid(&dir);

    let mut s = crate::common::new_session(Project::default());
    for path in [dir.clone(), dir.join("hdr.adf")] {
        let result = s.run("layer.addData", &json!({"path": path})).unwrap();
        let layer = s.map().layer(result["layer"].as_u64().unwrap() as u32).unwrap();
        assert!(layer.name.starts_with("koppen"), "{}", layer.name);
        let r = layer.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
        assert_eq!((r.width, r.height), (4, 2));
        assert_eq!((r.value(0, 0, 0), r.value(0, 3, 0), r.value(0, 0, 1), r.value(0, 3, 1)), (Some(9.0), None, None, Some(9.0)));
        let e = r.extent();
        assert!((e.min_x - 10.0).abs() < 1e-9 && (e.max_x - 12.0).abs() < 1e-9 && (e.max_y - 41.0).abs() < 1e-9, "{e:?}");
    }
    let assumed = s.notices.iter().filter(|n| n.text.contains("prj.adf") && n.text.contains("read as WGS 84")).count();
    assert_eq!(assumed, 2, "{:?}", s.notices);

    // Saved and opened again, it is read from its folder again.
    let saved = serde_json::to_string(&s.project).unwrap();
    let mut t = crate::common::new_session(Project::default());
    t.run("project.openText", &json!({"text": saved})).unwrap();
    // Both layers, the one added by its folder and the one by its `hdr.adf`, are read from the folder again.
    let rasters: Vec<_> = t.map().layers.iter().filter_map(|l| l.raster.as_ref().map(|r| (l.name.clone(), r))).collect();
    assert_eq!(rasters.len(), 2, "{:?}", rasters.iter().map(|(n, _)| n).collect::<Vec<_>>());
    for (name, raster) in rasters {
        let again = raster.preview_ok("test fixture").unwrap_or_else(|| panic!("{name} has no pixels after reopening"));
        assert_eq!(again.value(0, 2, 1), Some(9.0), "{name}");
    }
    let sources: Vec<_> = s.map().layers.iter().filter_map(|l| l.raster.as_ref().map(|r| r.path.clone().unwrap_or_default())).collect();
    assert!(sources.iter().all(|src| src.ends_with("koppen")), "{sources:?}");

    // A grid folder called like a photo or a PDF is still a grid, with a "layer" given too (ignored, and said).
    for name in ["scene.jpg", "scene.pdf"] {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        write_grid(&dir);
        let result = s.run("layer.addData", &json!({"path": dir, "layer": "1"})).unwrap_or_else(|e| panic!("{name}: {e}"));
        let layer = s.map().layer(result["layer"].as_u64().unwrap() as u32).unwrap();
        let r = layer.raster.as_ref().and_then(|r| r.preview_ok("test fixture")).unwrap_or_else(|| panic!("{name} is not a raster"));
        assert_eq!((r.width, r.height, r.value(0, 0, 0)), (4, 2, Some(9.0)), "{name}");
    }

    // A folder without a header stays what it was: no reader.
    let empty = root.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let e = s.run("layer.addData", &json!({"path": empty})).unwrap_err();
    assert!(e.contains("unsupported file type"), "{e}");
}

/// A test's folder, removed when the test ends, passing or not.
#[cfg(not(target_arch = "wasm32"))]
struct Scratch(std::path::PathBuf);

#[cfg(not(target_arch = "wasm32"))]
impl Scratch {
    fn new(test: &str) -> Self {
        let root = std::env::temp_dir().join(format!("rustgis-aig-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Self(root)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A grid folder is a grid before it is an Esri package or the table of a Shapefile beside it, by its folder or its
/// `hdr.adf` alike; a package or a DBF file by those names keeps its route.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_grid_folder_named_like_a_package_or_a_dbf_table_is_added_as_a_grid() {
    let root = Scratch::new("package-names");
    let mut s = crate::common::new_session(Project::default());
    // A Shapefile that is not one, beside the folder called `x.dbf`: following it would fail.
    std::fs::write(root.0.join("x.shp"), "not a shapefile").unwrap();
    for name in ["rain.lpk", "x.lpkx", "x.ppkx", "x.dbf"] {
        let dir = root.0.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        write_grid(&dir);
        for path in [dir.clone(), dir.join("hdr.adf")] {
            let result = s.run("layer.addData", &json!({"path": path})).unwrap_or_else(|e| panic!("{name} {}: {e}", path.display()));
            let layer = s.map().layer(result["layer"].as_u64().unwrap() as u32).unwrap();
            let r = layer.raster.as_ref().and_then(|r| r.preview_ok("test fixture")).unwrap_or_else(|| panic!("{name} is not a raster"));
            assert_eq!((r.width, r.height, r.value(0, 0, 0)), (4, 2, Some(9.0)), "{name}");
        }
    }
    // A package file is still a package: refused or unpacked as before, never read as a grid.
    let package = root.0.join("real.lpk");
    std::fs::write(&package, "not a zip").unwrap();
    let e = s.run("layer.addData", &json!({"path": package})).unwrap_err();
    assert!(!e.contains("Arc/Info"), "{e}");
}

/// A grid is read from the header named: `Hdr.Adf` alone in its folder, or the one of two spellings that was given.
/// A folder holding only `Hdr.Adf` isn't looked through for it, so that layer keeps the header as its source.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_explicit_header_in_any_case_is_the_one_added() {
    let root = Scratch::new("header-case");
    let mut s = crate::common::new_session(Project::default());
    let only = root.0.join("only");
    std::fs::create_dir_all(&only).unwrap();
    write_grid(&only);
    std::fs::rename(only.join("hdr.adf"), only.join("Hdr.Adf")).unwrap();
    let mut paths = vec![only.join("Hdr.Adf")];
    let both = root.0.join("both");
    std::fs::create_dir_all(&both).unwrap();
    write_grid(&both);
    // A file system that doesn't tell the two spellings apart holds one file under both: it has no such fixture, so
    // `HDR.ADF` is looked for before it is made (copying would truncate the header it copies from).
    if !both.join("HDR.ADF").exists() {
        std::fs::copy(both.join("hdr.adf"), both.join("HDR.ADF")).unwrap();
        // The other spelling is a floating-point grid, which isn't read yet.
        let mut stale = std::fs::read(both.join("hdr.adf")).unwrap();
        stale[16..20].copy_from_slice(&2i32.to_be_bytes());
        std::fs::write(both.join("hdr.adf"), stale).unwrap();
        paths.push(both.join("HDR.ADF"));
    }
    for path in paths {
        let result = s.run("layer.addData", &json!({"path": path})).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let layer = s.map().layer(result["layer"].as_u64().unwrap() as u32).unwrap();
        let r = layer.raster.as_ref().and_then(|r| r.preview_ok("test fixture")).unwrap();
        assert_eq!((r.width, r.height, r.value(0, 0, 0)), (4, 2, Some(9.0)), "{}", path.display());
    }
}

/// Mosaic Rasters takes file paths whose files its inputs don't list, so a folder named like a raster file stays refused
/// ("not a regular file") even when it holds an Arc/Info grid: it would read the grid's companion files unchecked.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn mosaic_rasters_refuses_a_grid_folder_named_like_a_raster_file() {
    let root = Scratch::new("mosaic");
    let mut s = crate::common::new_session(Project::default());
    let inputs: Vec<_> = ["a.tif", "b.tif"]
        .iter()
        .map(|name| {
            let dir = root.0.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            write_grid(&dir);
            dir.display().to_string()
        })
        .collect();
    let e = s.run("raster.mosaic", &json!({"inputs": inputs, "name": "joined"})).unwrap_err();
    assert!(e.contains("not a regular file"), "{e}");
}

/// The same for a STAC mosaic's list: a grid folder called `tiles.json` is not read as a list.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_stac_mosaic_list_that_is_a_grid_folder_is_refused() {
    let root = Scratch::new("stac-list");
    let mut s = crate::common::new_session(Project::default());
    let dir = root.0.join("tiles.json");
    std::fs::create_dir_all(&dir).unwrap();
    write_grid(&dir);
    let e = s.run("stac.addMosaic", &json!({"path": dir})).unwrap_err();
    assert!(e.contains("not a regular file"), "{e}");
}

/// A grid folder named like a picture (`x.tif`) refuses `"as": "scan"`, and one named like a GrADS
/// descriptor (`rain.ctl`) says `"undef": false` is ignored without dropping its no-data value.
/// A `vat.adf` inside the folder gives a coded `dropped.value-table` notice.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn grid_folder_options_and_value_table_notice() {
    let root = Scratch::new("options");
    let mut s = crate::common::new_session(Project::default());

    let tif_grid = root.0.join("x.tif");
    std::fs::create_dir_all(&tif_grid).unwrap();
    write_grid(&tif_grid);
    let e = s.run("layer.addData", &json!({"path": tif_grid, "as": "scan"})).unwrap_err();
    assert!(e.contains("\"as\": \"scan\""), "{e}");
    // Without `"as": "scan"`, the same folder opens as a georeferenced grid.
    let ok = s.run("layer.addData", &json!({"path": tif_grid})).unwrap();
    let layer = s.map().layer(ok["layer"].as_u64().unwrap() as u32).unwrap();
    assert!(layer.raster.as_ref().and_then(|r| r.preview_ok("test fixture")).is_some_and(|r| r.georeferenced));

    let ctl_grid = root.0.join("rain.ctl");
    std::fs::create_dir_all(&ctl_grid).unwrap();
    write_grid(&ctl_grid);
    std::fs::write(ctl_grid.join("vat.adf"), b"vat").unwrap();
    let mark = s.notice_mark();
    let res = s.run("layer.addData", &json!({"path": ctl_grid, "undef": false})).unwrap();
    let notices = s.notices_since(mark);
    assert!(notices.iter().any(|n| n.text.contains("\"undef\"")), "{notices:?}");
    assert!(notices.iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedValueTable)), "{notices:?}");
    let layer = s.map().layer(res["layer"].as_u64().unwrap() as u32).unwrap();
    let r = layer.raster.as_ref().and_then(|r| r.preview_ok("test fixture")).unwrap();
    // No-data cells stay no-data even though `"undef": false` was passed.
    assert_eq!(r.value(0, 3, 0), None);
}

/// An Arc/Info grid's folder can be named `.ctl`: a GrADS layer repaired to it keeps no choice of a
/// GrADS grid.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_grads_choice_isnt_kept_for_an_arc_info_grid_named_ctl() {
    struct Root(std::path::PathBuf);
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root = Root(std::env::temp_dir().join(format!("rustgis-aig-ctl-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&root.0);
    let grid = root.0.join("rain.ctl");
    std::fs::create_dir_all(&grid).unwrap();
    write_grid(&grid);
    let ctl = root.0.join("W.ctl");
    let text = "DSET ^W.bin\nUNDEF -1\nXDEF 2 LINEAR 10 1\nYDEF 2 LINEAR 40 1\nZDEF 1 LEVELS 1000\nTDEF 2 LINEAR 00Z01JAN2026 1dy\nVARS 1\nrr 0 99 rain\nENDVARS\n";
    std::fs::write(&ctl, text).unwrap();
    std::fs::write(root.0.join("W.bin"), [1f32, 1.0, 1.0, 1.0, 2.0, 2.0, 2.0, 2.0].map(f32::to_le_bytes).concat()).unwrap();
    let mut s = crate::common::new_session(Project::default());
    let r = s.run("layer.addData", &json!({"path": ctl, "index": {"time": 1}})).unwrap();
    let kept = |s: &Session| s.map().layers[0].raster.as_ref().unwrap().subdataset.clone();
    assert_eq!(kept(&s).as_deref(), Some("grads:[time=1]"));
    for path in [&grid, &ctl] {
        s.run("layer.repairSource", &json!({"layer": r["layer"], "path": path})).unwrap();
        assert_eq!(kept(&s), None, "{}", path.display());
        let saved = serde_json::to_value(&s.project).unwrap();
        assert!(!saved["requires"].as_array().is_some_and(|r| r.contains(&json!("grads-grid"))), "{}", path.display());
    }
}
