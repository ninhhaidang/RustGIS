//! A saved layer's system that a full table can't take: the series says its fallback. In its own
//! test binary: the table of custom systems is global to the process.

use rustgis_data::loss::LossCode;
use rustgis_data::raster::Crs;
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

fn custom_wkt(i: usize) -> String {
    let lon = 10.0 + i as f64 * 0.01;
    let fe = 500_000 + i * 10;
    format!(
        r#"PROJCS["Custom {i}",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",{lon}],PARAMETER["scale_factor",0.9996],PARAMETER["false_easting",{fe}],PARAMETER["false_northing",0],UNIT["metre",1]]"#
    )
}

/// ED50 with a shift of its own: read by EPSG:4230 alone when the table has no room for it.
const SHIFTED: &str = r#"GEOGCS["ED50",DATUM["European_Datum_1950",SPHEROID["International 1924",6378388,297],TOWGS84[-80,-90,-110,0,0,0,0]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433],AUTHORITY["EPSG","4230"]]"#;

/// A Zarr store of `t` (time × y × x, 1 × 2 × 2) that says no coordinate system.
fn store() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rustgis-full-table-zarr-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for d in ["t", "y", "x", "time"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    let arr = |shape: Value, dtype: &str| json!({"shape": shape, "chunks": shape, "dtype": dtype, "compressor": null, "fill_value": null, "filters": null, "order": "C", "zarr_format": 2});
    let meta = json!({"metadata": {
        ".zgroup": {"zarr_format": 2},
        "t/.zarray": arr(json!([1, 2, 2]), "<f4"),
        "t/.zattrs": {"_ARRAY_DIMENSIONS": ["time", "y", "x"]},
        "y/.zarray": arr(json!([2]), "<f4"),
        "y/.zattrs": {"_ARRAY_DIMENSIONS": ["y"]},
        "x/.zarray": arr(json!([2]), "<f4"),
        "x/.zattrs": {"_ARRAY_DIMENSIONS": ["x"]},
        "time/.zarray": arr(json!([1]), "<i4"),
        "time/.zattrs": {"_ARRAY_DIMENSIONS": ["time"], "units": "days since 2001-01-01"},
    }, "zarr_consolidated_format": 1});
    std::fs::write(dir.join(".zmetadata"), meta.to_string()).unwrap();
    std::fs::write(dir.join(".zgroup"), r#"{"zarr_format":2}"#).unwrap();
    let f32s = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    std::fs::write(dir.join("y/0"), f32s(&[40.0, 41.0])).unwrap();
    std::fs::write(dir.join("x/0"), f32s(&[1.0, 2.0])).unwrap();
    std::fs::write(dir.join("time/0"), 0i32.to_le_bytes()).unwrap();
    std::fs::write(dir.join("t/0.0.0"), f32s(&[1.0, 2.0, 3.0, 4.0])).unwrap();
    dir
}

#[test]
fn a_series_says_a_saved_system_s_fallback_at_a_full_table() {
    let dir = store();
    let mut s = Session::new(Project::default());
    let added = s.run("layer.addZarr", &json!({"path": dir.display().to_string(), "variable": "t", "crs": "EPSG:4230"}));
    let id = added.unwrap()["layer"].as_u64().unwrap();
    // As a project saved in another run gives it: this run's table has never held it.
    s.map_mut().layers.iter_mut().find_map(|l| l.raster.as_mut()).unwrap().crs = Some(SHIFTED.into());
    for i in 0..1024 {
        if Crs::parse(&custom_wkt(i)).is_err() {
            break;
        }
    }
    let mark = s.notice_mark();
    s.run("zarr.series", &json!({"layer": id, "lon": 1.0, "lat": 40.0})).unwrap();
    let notices = s.notices_since(mark);
    // Not by the loss code alone: ED50's missing grid is said under it too.
    assert!(
        notices.iter().any(|n| n.loss() == Some(LossCode::ApproximatedTransformation) && n.text.contains("is set aside")),
        "{:?}",
        notices.iter().map(|n| &n.text).collect::<Vec<_>>()
    );
    std::fs::remove_dir_all(&dir).ok();
}
