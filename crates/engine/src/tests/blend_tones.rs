//! The Soft Light, Hard Light, Color and Luminosity blends (#3998): the commands and the saved
//! project.

use rustgis_map::effects::Blend;
use serde_json::{Value, json};

use crate::Session;
use crate::project::Project;

fn requires(s: &Session) -> Value {
    serde_json::to_value(&s.project).unwrap().get("requires").cloned().unwrap_or(json!([]))
}

/// `layer.blend` takes each on a layer and between its features, and `map.addTiles` and
/// `map.setTiles` on a tile layer; the project names them only while something uses one.
#[test]
fn the_commands_set_each_mode() {
    let mut s = super::world();
    s.run(
        "map.addTiles",
        &json!({"url": "https://tiles.example/{z}/{x}/{y}.png", "name": "Relief", "kind": "raster", "blend": "softLight"}),
    )
    .unwrap();
    assert_eq!((s.map().tiles[0].blend, requires(&s)), (Blend::SoftLight, json!(["blend-tones"])));
    s.run("map.setTiles", &json!({"index": 0, "blend": "normal"})).unwrap();
    assert_eq!(requires(&s), json!([]));
    let modes =
        [("softLight", Blend::SoftLight), ("hardlight", Blend::HardLight), ("Color", Blend::Color), ("luminosity", Blend::Luminosity)];
    for (code, blend) in modes {
        s.run("layer.blend", &json!({"layer": "Cities", "mode": code})).unwrap();
        assert_eq!((s.map().layer_by_name("Cities").unwrap().blend, requires(&s)), (blend, json!(["blend-tones"])));
        s.run("edit.undo", &Value::Null).unwrap();
        s.run("layer.blend", &json!({"layer": "Cities", "features": code})).unwrap();
        let l = s.map().layer_by_name("Cities").unwrap();
        assert_eq!((l.blend, l.feature_blend, requires(&s)), (Blend::Normal, blend, json!(["feature-blend", "blend-tones"])));
        s.run("edit.undo", &Value::Null).unwrap();
        assert_eq!(requires(&s), json!([]));
    }
}

/// The fixture opens with its layer and tile layer blended and saves as it was; a layer file of the
/// one names the modes too.
#[test]
fn a_saved_project_opens_with_them() {
    let p = Project::from_json(include_str!("../../../../schema/fixtures/blend_tones.rgis")).unwrap();
    let blends = |p: &Project| (p.maps[0].layers[0].blend, p.maps[0].tiles[0].blend);
    assert_eq!(blends(&p), (Blend::Luminosity, Blend::SoftLight));
    let saved = serde_json::to_value(&p).unwrap();
    assert_eq!(saved["requires"], json!(["blend-tones"]));
    assert_eq!(blends(&Project::from_json(&saved.to_string()).unwrap()), blends(&p));
    let file: Value = serde_json::from_slice(&crate::project::layer_file_bytes(&p.maps[0].layers[0]).unwrap()).unwrap();
    assert_eq!(file["requires"], json!(["blend-tones"]));
}
