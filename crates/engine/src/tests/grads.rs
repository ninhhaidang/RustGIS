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

    let mut s = Session::new(Project::default());
    let result = s.run("layer.addData", &json!({"path": ctl, "layer": "rr"})).unwrap();
    let layer = s.map().layer(result["layer"].as_u64().unwrap() as u32).unwrap();
    let r = layer.raster.as_ref().unwrap().data.as_ref().unwrap();
    assert_eq!((r.width, r.height, r.value(0, 1, 0)), (4, 3, Some(603.0)));
    let e = r.extent();
    assert!((e.min_x - -82.25).abs() < 1e-9 && (e.max_x - -80.25).abs() < 1e-9, "{e:?}");
    let said = |s: &Session, text: &str| s.notices.iter().filter(|n| n.text.ends_with(text)).count();
    assert_eq!(said(&s, "7 of its 12 cells are UNDEF (0), read as no data"), 1, "{:?}", s.notices);
    assert_eq!(said(&s, "TDEF gives 31 times, but the data file holds 1 time"), 1, "{:?}", s.notices);
    assert_eq!(
        said(&s, "the \"layer\" given is ignored: a GrADS descriptor is read at its first variable, level and time"),
        1,
        "{:?}",
        s.notices
    );

    // Saved and opened again, it is read from its descriptor again.
    let saved = serde_json::to_string(&s.project).unwrap();
    let mut t = Session::new(Project::default());
    t.run("project.openText", &json!({"text": saved})).unwrap();
    let again = t.map().layer_by_name("S11166352").and_then(|l| l.raster.as_ref()).and_then(|r| r.data.as_ref()).unwrap();
    assert_eq!(again.value(0, 2, 2), Some(7.0));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_grads_descriptor_alone_is_refused_as_an_upload() {
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(RAIN);
    let e =
        Session::new(Project::default()).run("layer.addDataBytes", &json!({"fileName": "rain.ctl", "data": data})).unwrap_err().to_string();
    assert!(e.contains(rustgis_data::raster::grads::NEEDS_ITS_DATA), "{e}");
}
