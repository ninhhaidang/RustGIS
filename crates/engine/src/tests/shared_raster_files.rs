//! Raster layers sharing one embedded file in a saved project (#3442).

use rustgis_data::loss::LossCode;
use serde_json::{Value, json};

use crate::Project;
use crate::project::{ALL_PARTS, ReadNotice};

/// A project with two raster layers sharing one embedded file, saved, and the second layer's
/// index in the saved map's layers.
fn saved_pair() -> (Value, usize) {
    let mut s = super::world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": super::dem_b64()})).unwrap();
    let first = s.map().layers.iter().find(|l| l.is_raster()).unwrap().clone();
    s.map_mut().add_layer(first);
    let text: Value = serde_json::to_value(&s.project).unwrap();
    let second = text["maps"][0]["layers"].as_array().unwrap().iter().position(|l| !l["raster"]["embedded_same"].is_null()).unwrap();
    (text, second)
}

fn lost(p: &mut Project) -> Vec<ReadNotice> {
    p.take_read_notices(&ALL_PARTS).into_iter().filter(|n| n.text.english().contains("sharing an embedded file")).collect()
}

/// A raster layer naming a shared file the project doesn't hold for it (a hand edit) is left
/// without data and said, with its loss code; a project whose shared files are all there says
/// nothing.
#[test]
fn a_shared_raster_file_the_project_lacks_is_said() {
    let (text, second) = saved_pair();
    let mut clean = Project::from_json(&text.to_string()).unwrap();
    assert!(lost(&mut clean).is_empty());
    let rasters = clean.maps[0].layers.iter().filter_map(|l| l.raster.as_ref());
    assert!(rasters.clone().count() == 2 && rasters.into_iter().all(|r| r.embedded.is_some()));

    let mut edited = text.clone();
    edited["maps"][0]["layers"][second]["raster"]["embedded_same"] = json!(9999);
    let mut p = Project::from_json(&edited.to_string()).unwrap();
    let said = lost(&mut p);
    assert_eq!(said.len(), 1, "{:?}", said.iter().map(|n| n.text.english()).collect::<Vec<_>>());
    assert_eq!(said[0].loss, Some(LossCode::DroppedReference));
    assert!(said[0].text.english().starts_with("1 raster layer(s)"), "{}", said[0].text.english());
    let layer = p.maps[0].layers.get(second).and_then(|l| l.raster.as_ref()).unwrap();
    assert!(layer.embedded.is_none() && !layer.embedded_lost);

    // In an offline snapshot: said as the project opens, not when only its maps are imported.
    let mut file = text_with_snapshot(&edited);
    file["maps"][0] = text["maps"][0].clone();
    let mut opened = Project::from_json(&file.to_string()).unwrap();
    assert_eq!(lost(&mut opened).len(), 1);
    let mut maps = Project::from_import_maps_json(&file.to_string(), None, 1).unwrap();
    assert!(lost(&mut maps).is_empty());
}

/// `edited` with its first map also kept as an offline snapshot.
fn text_with_snapshot(edited: &Value) -> Value {
    let mut file = edited.clone();
    let extent = json!({"min_x": 0.0, "min_y": 0.0, "max_x": 1.0, "max_y": 1.0});
    file["offline_areas"] = json!([{"name": "Field", "map": "Map", "extent": extent, "created": 0.0, "data": edited["maps"][0].clone()}]);
    file
}

/// A map file imported on its own says a shared raster file it lacks as `map.import` reads it,
/// with its loss code; a clean map file says nothing.
#[test]
fn a_map_files_lost_shared_raster_file_is_said_on_import() {
    let (text, second) = saved_pair();
    let lost_on_import = |map: &Value| {
        let mut s = super::world();
        let mark = s.notices.len();
        s.run("map.import", &json!({"text": map.to_string()})).unwrap();
        s.notices[mark..].iter().filter(|n| n.text.contains("sharing an embedded file")).map(|n| n.loss()).collect::<Vec<_>>()
    };
    assert_eq!(lost_on_import(&text["maps"][0]), []);
    let mut map = text["maps"][0].clone();
    map["layers"][second]["raster"]["embedded_same"] = json!(9999);
    assert_eq!(lost_on_import(&map), [Some(LossCode::DroppedReference)]);
}
