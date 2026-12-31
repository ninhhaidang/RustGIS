//! What of a cube's credits (#5081) needs the crate's own functions or its test stores. The rest is in
//! `tests/integration/credit_passed_on.rs`.

use super::*;
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};

/// The outputs added before one that fails stay on the map, so what changed in their credits is
/// said then too.
#[test]
fn the_credits_changed_are_said_when_a_later_output_fails() {
    let mut s = Session::new(Project::default());
    let gt = GeoTransform { origin_x: 10.0, origin_y: 42.0, pixel_width: 1.0, pixel_height: -1.0 };
    let mut r = Raster::new("mean", 2, 2, vec![vec![1.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    (r.copyright, r.credits) = (Some("Fundação".into()), vec!["Fundação".into()]);
    let mark = s.notice_mark();
    let made = [crate::cmd::cube::output_layer(r), Err("the disk is full".to_string())];
    assert_eq!(crate::cmd::cube::add_each(&mut s, made.into_iter(), 1), Err("the disk is full".to_string()));
    assert_eq!(s.map().layer_by_name("mean").and_then(|l| l.credit_shown()), Some("Fundação"));
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.to_string()).collect();
    assert!(said.iter().any(|t| t.starts_with("mean: ") && t.contains("2 characters as ?")), "{said:?}");
    assert_eq!(s.losses_given(), &[(rustgis_data::loss::LossCode::ChangedEncoding, 1)]);
}

/// A Zarr layer's credit goes to what is made of its store's dates.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_zarr_layers_summary_keeps_its_credit() {
    let _cache = zarr_cache_lock();
    let (dir, path) = zarr_store_over_time("credit");
    let mut s = Session::new(Project::default());
    let layer = s.run("layer.addZarr", &json!({"path": path, "variable": "t", "index": {"time": 0}})).unwrap()["layer"].clone();
    s.run("layer.credit", &json!({"layer": layer, "credit": "Reanalysis Centre"})).unwrap();
    let out = s.run("cube.reduce", &json!({"layer": layer, "stat": "mean"})).unwrap();
    let id = out["layers"][0].as_u64().unwrap() as u32;
    assert_eq!(s.map().layer(id).unwrap().credit_shown(), Some("Reanalysis Centre"));
    let _ = std::fs::remove_dir_all(dir);
}
