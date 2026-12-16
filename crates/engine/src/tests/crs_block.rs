//! A dataset's coordinate system block (`crs_block`, #1853 piece 7): the vertical system of its
//! heights, read, kept and saved again unchanged, requiring `crs-block`.

use rustgis_data::crs_block::CrsBlock;
use rustgis_data::loss::LossCode;
use rustgis_data::raster::Crs;
use serde_json::{Value, json};

use crate::project::ALL_PARTS;
use crate::{Project, Session};

const FIXTURE: &str = include_str!("../../../../schema/fixtures/crs_block.rgis");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).unwrap()
}

/// The fixture's layer is held in Tennessee State Plane (US survey feet) with heights in NAVD88
/// height (US survey feet), and its table has heights in a vertical system the file didn't give.
#[test]
fn the_fixture_opens_with_its_vertical_systems_and_saves_them_unchanged() {
    let mut p = Project::from_json(FIXTURE).unwrap();
    assert!(p.take_read_notices(&ALL_PARTS).is_empty());
    let layer = &p.maps[0].layers[0].dataset;
    assert_eq!(layer.coord_crs(), Crs::Epsg(2274));
    let axis = layer.crs_block.as_ref().and_then(CrsBlock::vertical_axis).unwrap();
    assert_eq!((axis.epsg, axis.down), (Some(6360), false));
    assert!((axis.to_meter - 1200.0 / 3937.0).abs() < 1e-12, "{}", axis.to_meter);
    assert!(p.tables[0].dataset.crs_block.as_ref().unwrap().is_unknown());
    assert!(p.required_capabilities().contains(&"crs-block"));

    let saved = serde_json::to_value(&p).unwrap();
    let expected = fixture();
    let layer = &saved["maps"][0]["layers"][0]["dataset"];
    assert_eq!(layer["crs_block"], expected["maps"][0]["layers"][0]["dataset"]["crs_block"]);
    assert_eq!(layer["held_in"], json!({"Epsg": 2274}));
    assert_eq!(saved["tables"][0]["crs_block"], json!({"vertical": "unknown"}));
    let requires = saved["requires"].as_array().unwrap();
    assert!(requires.contains(&json!("crs-block")), "{requires:?}");
    let again = Project::from_json(&saved.to_string()).unwrap();
    assert_eq!(again.maps[0].layers[0].dataset.crs_block, p.maps[0].layers[0].dataset.crs_block);
    assert_eq!(again.tables[0].dataset.crs_block, p.tables[0].dataset.crs_block);
}

/// A layer read in place (a window onto its source) keeps its block and requires `crs-block`:
/// reading the source again doesn't give it back, so the project holds the only copy.
#[test]
fn a_layer_read_in_place_keeps_its_block() {
    let mut p = Project::from_json(FIXTURE).unwrap();
    p.tables.clear();
    p.maps[0].layers[0].dataset.windowed = true;
    assert!(p.required_capabilities().contains(&"crs-block"));
    let saved = serde_json::to_value(&p).unwrap();
    let expected = fixture();
    assert_eq!(saved["maps"][0]["layers"][0]["dataset"]["crs_block"], expected["maps"][0]["layers"][0]["dataset"]["crs_block"]);
    assert!(saved["requires"].as_array().unwrap().contains(&json!("crs-block")));
}

/// Without a block, nothing is saved for it and nothing is required: projects are saved as before.
#[test]
fn no_block_saves_as_before() {
    let mut text = fixture();
    text["maps"][0]["layers"][0]["dataset"].as_object_mut().unwrap().remove("crs_block");
    text["tables"][0].as_object_mut().unwrap().remove("crs_block");
    text["requires"] = json!(["native-coordinates"]);
    let p = Project::from_json(&text.to_string()).unwrap();
    assert!(!p.required_capabilities().contains(&"crs-block"));
    let saved = serde_json::to_value(&p).unwrap();
    assert!(saved["maps"][0]["layers"][0]["dataset"].get("crs_block").is_none());
    assert!(saved["tables"][0].get("crs_block").is_none());
}

/// A vertical system this version can't use (a horizontal one in its place, one from a newer
/// RustGIS) is taken as unknown, said once with the layer's and table's names, and saved again as
/// it was read.
#[test]
fn a_vertical_system_it_cant_use_is_said_once_and_kept() {
    let mut text = fixture();
    let geographic = json!({"type": "GeographicCRS", "name": "not heights"});
    let dynamic = json!("a word a later release gives");
    text["maps"][0]["layers"][0]["dataset"]["crs_block"] = json!({"vertical": geographic});
    text["tables"][0]["crs_block"] = json!({"vertical": dynamic});
    let mut p = Project::from_json(&text.to_string()).unwrap();
    assert!(p.maps[0].layers[0].dataset.crs_block.as_ref().unwrap().is_unknown());
    let said: Vec<_> = p.take_read_notices(&ALL_PARTS).into_iter().map(|n| (n.loss, n.text.english())).collect();
    let about: Vec<_> = said.iter().filter(|(code, _)| *code == Some(LossCode::AssumedVerticalCrs)).collect();
    // One notice for the kind, with the count and both names.
    assert_eq!(about.len(), 1, "{said:?}");
    assert!(about[0].1.starts_with("2 layer(s) or table(s)"), "{said:?}");
    assert!(about[0].1.contains("'Benchmarks'") && about[0].1.contains("'Soundings'"), "{said:?}");
    assert!(p.take_read_notices(&ALL_PARTS).is_empty(), "said once");
    let saved = serde_json::to_value(&p).unwrap();
    assert_eq!(saved["maps"][0]["layers"][0]["dataset"]["crs_block"], json!({"vertical": geographic}));
    assert_eq!(saved["tables"][0]["crs_block"], json!({"vertical": dynamic}));
    assert!(saved["requires"].as_array().unwrap().contains(&json!("crs-block")));
}

/// A block that isn't one (no `vertical`, a number) refuses the project, as any
/// other value of the wrong shape does.
#[test]
fn a_block_of_the_wrong_shape_refuses_the_project() {
    for block in [json!({}), json!({"vertical": 5}), json!("unknown")] {
        let mut text = fixture();
        text["tables"][0]["crs_block"] = block.clone();
        assert!(Project::from_json(&text.to_string()).is_err(), "{block}");
    }
}

/// A layer file keeps the block and requires `crs-block`; adding it back keeps it, and one it can't
/// use is said as the layer is added.
#[test]
fn a_layer_file_keeps_the_block() {
    let dir = Dir::new();
    let dir = dir.0.as_path();
    for usable in [true, false] {
        let mut text = fixture();
        if !usable {
            text["maps"][0]["layers"][0]["dataset"]["crs_block"] = json!({"vertical": {"type": "VerticalCRS"}});
        }
        let mut s = Session::new(Project::from_json(&text.to_string()).unwrap());
        let path = dir.join(format!("benchmarks-{usable}.rgislyr"));
        let path = path.to_str().unwrap();
        s.run("layer.save", &json!({"layer": "Benchmarks", "path": path})).unwrap();
        let file: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(file["requires"].as_array().unwrap().contains(&json!("crs-block")), "{}", file["requires"]);
        let mark = s.notice_mark();
        s.run("layer.addLayerFile", &json!({"path": path})).unwrap();
        let said: Vec<String> =
            s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::AssumedVerticalCrs)).map(|n| n.text.clone()).collect();
        assert_eq!(said.len(), usize::from(!usable), "{said:?}");
        assert!(said.iter().all(|t| t.contains("'Benchmarks (2)'")), "{said:?}");
        // Saved again as the file has it.
        let block = |name: &str| serde_json::to_value(&s.map().layer_by_name(name).unwrap().dataset.crs_block).unwrap();
        assert_eq!(Some(&block("Benchmarks (2)")), found(&file, "crs_block"), "{file}");
        assert_eq!(block("Benchmarks (2)"), block("Benchmarks"));
    }
}

/// A directory of the test's own, removed when dropped, a failed assertion too.
struct Dir(std::path::PathBuf);

impl Dir {
    fn new() -> Dir {
        let path = std::env::temp_dir().join(format!("rustgis-crs-block-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Dir(path)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The first value under `key`, at any depth.
fn found<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(m) => m.get(key).or_else(|| m.values().find_map(|v| found(v, key))),
        Value::Array(a) => a.iter().find_map(|v| found(v, key)),
        _ => None,
    }
}
