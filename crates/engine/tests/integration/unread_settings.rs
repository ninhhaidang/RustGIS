//! Settings of a saved layer, style or tile layer that don't read are left out and said (#2008).

use super::common::new_session;
use rustgis_data::loss::LossCode;
use rustgis_engine::Project;
use serde_json::{Value, json};

/// The losses said on opening `project`.
fn said(project: &Value) -> Vec<(LossCode, String)> {
    let s = new_session(Project::from_json(&project.to_string()).unwrap());
    s.notices.iter().filter_map(|n| Some((n.loss()?, n.text.clone()))).collect()
}

/// A project with one layer of every kind of setting read leniently, whole.
fn whole() -> Value {
    let mut s = super::common::world();
    s.run("map.addTiles", &json!({"url": "https://tiles.example/{z}/{x}/{y}.png", "name": "Tiles"})).unwrap();
    serde_json::from_str(&s.project.saved_text(None).unwrap().0).unwrap()
}

#[test]
fn settings_that_do_not_read_are_said_once_with_their_count() {
    let whole = whole();
    assert_eq!(said(&whole), [], "what RustGIS writes says nothing");
    let name = whole["maps"][0]["layers"][0]["name"].as_str().unwrap().to_string();
    for (key, damaged, n) in [
        ("symbol_by", json!({"size": 5}), 1),
        ("symbol_by", json!("no"), 1),
        ("fill_layers", json!("no"), 1),
        ("fill_layers", json!([{}, 7, "x"]), 2),
        ("fill_layers", json!(vec![json!({}); rustgis_map::fills::MAX_FILLS + 3]), 3),
        ("no_fill", json!({"how": "later"}), 1),
        ("hidden_fills", json!(5), 1),
    ] {
        let mut project = whole.clone();
        project["maps"][0]["layers"][0][key] = damaged.clone();
        let losses = said(&project);
        let one = losses.len() == 1 && losses[0].0 == LossCode::DroppedValue;
        assert!(one && losses[0].1.starts_with(&format!("{n} setting(s) in '{name}'")), "{key} {damaged}: {losses:?}");
    }
    // A reference scale out of range has a notice of its own, and only that one.
    let mut project = whole.clone();
    project["maps"][0]["layers"][0]["reference_scale"] = json!(-4);
    let losses = said(&project);
    assert!(
        losses.len() == 1 && losses[0].0 == LossCode::DroppedValue && losses[0].1.contains("reference scale out of range"),
        "{losses:?}"
    );
    // None given is no loss.
    for key in ["symbol_by", "fill_layers", "reference_scale"] {
        let mut project = whole.clone();
        project["maps"][0]["layers"][0][key] = Value::Null;
        assert_eq!(said(&project), [], "{key}");
    }
}

#[test]
fn a_tile_layers_settings_that_do_not_read_are_said() {
    let whole = whole();
    let web = "https://tiles.example/legend.png";
    for (key, given, lost) in [
        ("bounds", json!([1, 2]), true),
        ("bounds", json!([0, 0, 1, 1]), false),
        ("legends", json!([{"url": web}, 7]), true),
        ("legends", json!([{"url": web}]), false),
        ("legends", json!([{"url": web, "minScale": "5"}]), true),
        ("legends", json!([{"url": web, "maxScale": -4}]), true),
        ("legends", json!([{"url": web, "minScale": 5, "maxScale": null}]), false),
        ("hiddenLayers", json!(["roads", 7]), true),
        ("hiddenLayers", json!(["roads", "roads"]), false),
    ] {
        let mut project = whole.clone();
        let tiles = project["maps"][0]["tiles"].as_array_mut().unwrap();
        tiles.last_mut().unwrap()[key] = given.clone();
        let losses = said(&project);
        assert_eq!(!losses.is_empty(), lost, "{key} {given}: {losses:?}");
        let what = "1 tile coverage, legend, hidden layer or numeric setting(s) left out or brought into range";
        assert!(losses.iter().all(|(code, text)| *code == LossCode::ChangedRepaired && text.contains(what)), "{losses:?}");
        // So does a map file.
        let mut s = super::common::world();
        let from = s.notices.len();
        s.run("map.import", &json!({"text": project["maps"][0].to_string()})).unwrap();
        let losses: Vec<_> = s.notices[from..].iter().filter(|n| n.text.contains(what)).filter_map(|n| n.loss()).collect();
        assert_eq!(losses, if lost { vec![LossCode::ChangedRepaired] } else { Vec::new() }, "{key} {given} in a map file");
    }
}

/// A tile layer that opens as a raster layer still says its settings, one past the most a map takes
/// doesn't, and an offline area's tile layers say theirs as the project opens.
#[test]
fn a_tile_layers_unread_settings_are_said_wherever_it_ends_up() {
    let whole = whole();
    let map = &whole["maps"][0];
    let tile = map["tiles"].as_array().unwrap().last().unwrap().clone();
    let damaged = |mut tile: Value, name: &str| {
        tile["name"] = json!(name);
        tile["bounds"] = json!([1, 2]);
        tile
    };
    // What an import says of them: once, however many.
    let imported = |tiles: Vec<Value>| {
        let mut map = map.clone();
        map["tiles"] = json!(tiles);
        let mut s = super::common::world();
        let from = s.notices.len();
        s.run("map.import", &json!({"text": map.to_string()})).unwrap();
        let said: Vec<_> = s.notices[from..].iter().filter(|n| n.text.contains("left out or brought into range")).collect();
        assert!(said.len() < 2 && said.iter().all(|n| n.loss() == Some(LossCode::ChangedRepaired)), "{said:?}");
        said.first().map(|n| n.text.clone()).unwrap_or_default()
    };
    let mut cog = damaged(tile.clone(), "Scene");
    cog["url"] = json!("https://tiles.example/scene.tif");
    cog["kind"] = json!("cog");
    let said_of = imported(vec![cog.clone()]);
    assert!(said_of.contains(": 1 tile") && said_of.contains("Scene"), "{said_of}");
    // With one that stays a tile layer, and a setting of its own out of range.
    let mut thick = damaged(tile.clone(), "Streets");
    thick["opacity"] = json!(2);
    let said_of = imported(vec![cog, thick]);
    assert!(said_of.contains(": 3 tile") && said_of.contains("Scene") && said_of.contains("Streets"), "{said_of}");
    let mut many = vec![tile.clone(); rustgis_map::tiles::MAX_TILE_LAYERS];
    many.push(damaged(tile.clone(), "Last"));
    assert_eq!(imported(many), "");
    // Those left out for their address take no place, and say nothing of their settings.
    let mut unusable = damaged(tile.clone(), "Unusable");
    unusable["url"] = json!("nowhere/{z}/{x}/{y}.png");
    let mut after = vec![unusable; rustgis_map::tiles::MAX_TILE_LAYERS];
    after.push(damaged(tile.clone(), "Kept"));
    let said_of = imported(after);
    assert!(said_of.contains(": 1 tile") && said_of.contains("Kept") && !said_of.contains("Unusable"), "{said_of}");

    let mut project = whole.clone();
    let mut area = map.clone();
    area["tiles"] = json!([damaged(tile, "Snapshot")]);
    let extent = json!({"min_x": 0.0, "min_y": 0.0, "max_x": 1.0, "max_y": 1.0});
    project["offline_areas"] = json!([{"name": "Field", "map": "World", "extent": extent, "created": 0.0, "data": area}]);
    let losses = said(&project);
    assert!(losses.iter().any(|(code, text)| *code == LossCode::ChangedRepaired && text.contains("Snapshot")), "{losses:?}");
}
