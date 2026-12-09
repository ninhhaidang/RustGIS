//! A city model (CityJSON or CityGML) that gives two or more layers is added as one layer group
//! named after its file (#4135), by itself and from a zip; a model of one layer, or one layer
//! picked, is added loose, as before.

use crate::{Project, Session};
use serde_json::{Value, json};

fn cityjson(types: &[&str]) -> String {
    let objects: serde_json::Map<String, Value> = types
        .iter()
        .enumerate()
        .map(|(i, ty)| {
            (format!("o{i}"), json!({"type": ty, "geometry": [{"type": "MultiSurface", "lod": "1", "boundaries": [[[0, 1, 2]]]}]}))
        })
        .collect();
    json!({
        "type": "CityJSON",
        "version": "2.0",
        "transform": {"scale": [1.0, 1.0, 1.0], "translate": [0.0, 0.0, 0.0]},
        "metadata": {"referenceSystem": "https://www.opengis.net/def/crs/EPSG/0/4326"},
        "vertices": [[0, 0, 0], [1, 0, 0], [1, 1, 0]],
        "CityObjects": objects,
    })
    .to_string()
}

fn citygml() -> String {
    let object = |ty: &str, x: u32| {
        format!(
            "<core:cityObjectMember><bldg:{ty}><bldg:lod1MultiSurface><gml:MultiSurface><gml:surfaceMember><gml:Polygon><gml:exterior>\
             <gml:LinearRing><gml:posList>{x} 52 0 {} 52 0 {} 53 0 {x} 52 0</gml:posList></gml:LinearRing>\
             </gml:exterior></gml:Polygon></gml:surfaceMember></gml:MultiSurface></bldg:lod1MultiSurface></bldg:{ty}></core:cityObjectMember>",
            x + 1,
            x + 1
        )
    };
    format!(
        r#"<core:CityModel xmlns:core="http://www.opengis.net/citygml/2.0" xmlns:bldg="http://www.opengis.net/citygml/building/2.0" xmlns:gml="http://www.opengis.net/gml"><gml:boundedBy><gml:Envelope srsName="EPSG:4326"><gml:lowerCorner>4 52</gml:lowerCorner><gml:upperCorner>6 53</gml:upperCorner></gml:Envelope></gml:boundedBy>{}{}</core:CityModel>"#,
        object("Building", 4),
        object("BuildingPart", 5)
    )
}

fn add_text(s: &mut Session, name: &str, text: &str) -> Value {
    s.run("layer.addDataText", &json!({"fileName": name, "text": text})).unwrap()
}

/// The names of a group's layers, top first.
fn members(s: &Session, group: usize) -> Vec<String> {
    s.map().groups[group].children.iter().map(|id| s.map().layer(*id).unwrap().name.clone()).collect()
}

#[test]
fn a_cityjson_model_of_several_layers_is_one_group() {
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    let r = add_text(&mut s, "town.city.json", &cityjson(&["Bridge", "Road"]));
    let cut = |n: &crate::Notice| n.loss() == Some(rustgis_data::loss::LossCode::ChangedCut);
    assert!(!s.notices_since(mark).iter().any(cut), "a name that fits is not cut");
    assert_eq!(s.map().groups.len(), 1);
    assert_eq!(s.map().groups[0].name, "town");
    assert_eq!(s.map().groups[0].id, r["group"].as_u64().unwrap() as u32);
    assert_eq!(s.map().layers.len(), 2);
    assert!(s.map().layers.iter().all(|l| s.map().group_of(l.id).is_some_and(|g| g.name == "town")));
    // Top first, as the map draws them: the order the layers had loose, the last added on top.
    assert_eq!(members(&s, 0), ["town Road", "town Bridge"]);
}

#[test]
fn a_citygml_model_of_several_layers_is_one_group() {
    let mut s = Session::new(Project::default());
    add_text(&mut s, "town.gml", &citygml());
    assert_eq!(s.map().groups.len(), 1);
    assert_eq!(s.map().groups[0].name, "town");
    assert_eq!(members(&s, 0).len(), 2);
}

#[test]
fn a_model_of_one_layer_or_one_layer_picked_is_loose() {
    let mut s = Session::new(Project::default());
    add_text(&mut s, "one.city.json", &cityjson(&["Road"]));
    assert!(s.map().groups.is_empty() && s.map().layers.len() == 1);
    let mut s = Session::new(Project::default());
    s.run("layer.addDataText", &json!({"fileName": "two.city.json", "text": cityjson(&["Bridge", "Road"]), "layer": "Road"})).unwrap();
    assert!(s.map().groups.is_empty() && s.map().layers.len() == 1);
}

#[test]
fn the_name_given_names_the_group_of_a_model_by_itself() {
    // Not the zip's: there, as before, a name goes to the first layer.
    let mut s = Session::new(Project::default());
    s.run("layer.addDataText", &json!({"fileName": "m.city.json", "text": cityjson(&["Bridge", "Road"]), "name": "Centre"})).unwrap();
    assert_eq!(s.map().groups[0].name, "Centre");
}

#[test]
fn a_long_file_name_is_cut_for_the_group_and_said() {
    let long = "a".repeat(crate::cmd::layer::MAX_LAYER_NAME + 20);
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    add_text(&mut s, &format!("{long}.city.json"), &cityjson(&["Bridge", "Road"]));
    assert_eq!(s.map().groups[0].name.chars().count(), crate::cmd::layer::MAX_LAYER_NAME);
    let said = s.notices_since(mark);
    assert!(said.iter().any(|n| n.text.contains("cut to") && n.loss() == Some(rustgis_data::loss::LossCode::ChangedCut)), "{said:?}");
}

#[test]
fn a_full_map_adds_the_model_loose_and_says_so() {
    let mut s = Session::new(Project::default());
    for i in 0..rustgis_map::MAX_GROUPS {
        s.map_mut().add_group(rustgis_map::LayerGroup::new(format!("g{i}")));
    }
    let mark = s.notice_mark();
    s.run("layer.addDataText", &json!({"fileName": "m.city.json", "text": cityjson(&["Bridge", "Road"])})).unwrap();
    assert_eq!(s.map().groups.len(), rustgis_map::MAX_GROUPS, "no group past the limit");
    assert_eq!(s.map().layers.len(), 2, "the layers are added loose");
    let said = s.notices_since(mark);
    assert!(said.iter().any(|n| n.text.ends_with("1 city model added without a group: a map holds at most 2000 groups")), "{said:?}");
}

#[test]
fn a_zip_past_the_group_limit_groups_what_fits_and_adds_the_rest_loose() {
    let path = zip(
        "limit",
        &[
            ("a.city.json", cityjson(&["Bridge", "Road"])),
            ("b.city.json", cityjson(&["Bridge", "Road"])),
            ("c.city.json", cityjson(&["Bridge", "Road"])),
        ],
    );
    let mut s = Session::new(Project::default());
    for i in 0..rustgis_map::MAX_GROUPS - 1 {
        s.map_mut().add_group(rustgis_map::LayerGroup::new(format!("g{i}")));
    }
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path})).unwrap();
    assert_eq!(s.map().groups.len(), rustgis_map::MAX_GROUPS);
    assert_eq!(s.map().layers.len(), 6);
    assert_eq!(s.map().layers.iter().filter(|l| s.map().group_of(l.id).is_none()).count(), 4);
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("2 city models")), "{:?}", s.notices_since(mark));
    remove_test_dir(&path);
}

#[test]
fn undo_takes_the_group_and_its_layers_in_one_step_and_a_saved_project_keeps_them() {
    let mut s = Session::new(Project::default());
    add_text(&mut s, "town.city.json", &cityjson(&["Bridge", "Road"]));
    let text = serde_json::to_string(&s.project).unwrap();
    let again = Project::from_json(&text).unwrap();
    assert_eq!(again.maps[0].groups.len(), 1);
    assert_eq!(again.maps[0].groups[0].children.len(), 2);
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.map().groups.is_empty() && s.map().layers.is_empty());
}

/// A zip of `members` in a folder of its own, named by the test (`tag`), removed by [`remove_test_dir`].
fn zip(tag: &str, members: &[(&str, String)]) -> String {
    let dir = std::env::temp_dir().join(format!("rustgis-citygroup-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("models.zip");
    let files: Vec<(String, Vec<u8>)> = members.iter().map(|(n, t)| (n.to_string(), t.clone().into_bytes())).collect();
    std::fs::write(&path, rustgis_data::zip::write(&files).unwrap()).unwrap();
    path.display().to_string()
}

fn remove_test_dir(path: &str) {
    let _ = std::fs::remove_dir_all(std::path::Path::new(path).parent().unwrap());
}

#[test]
fn each_model_of_a_zip_is_its_own_group_and_the_other_members_stay_loose() {
    let csv = "id,name\n1,a\n".to_string();
    let path = zip(
        "each",
        &[
            ("north/a.city.json", cityjson(&["Bridge", "Road"])),
            ("south/b.city.json", cityjson(&["Bridge", "Road"])),
            ("one/c.city.json", cityjson(&["Road"])),
            ("t.csv", csv),
        ],
    );
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path})).unwrap();
    let names: Vec<&str> = s.map().groups.iter().map(|g| g.name.as_str()).collect();
    assert_eq!(names, ["a", "b"], "the one-layer model and the table are not grouped");
    for g in 0..2 {
        assert_eq!(members(&s, g).len(), 2);
    }
    let loose = s.map().layers.iter().filter(|l| s.map().group_of(l.id).is_none()).count();
    assert_eq!(loose, 1, "the one-layer model; the csv is a table");
    remove_test_dir(&path);
}

#[test]
fn two_models_of_one_file_name_in_different_folders_are_two_groups() {
    let path =
        zip("same", &[("north/tile.city.json", cityjson(&["Bridge", "Road"])), ("south/tile.city.json", cityjson(&["Bridge", "Road"]))]);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path})).unwrap();
    assert_eq!(s.map().groups.len(), 2);
    assert!(s.map().groups.iter().all(|g| g.name == "tile" && g.children.len() == 2));
    remove_test_dir(&path);
}

#[test]
fn a_file_named_only_by_its_extension_still_names_its_group() {
    let mut s = Session::new(Project::default());
    add_text(&mut s, ".city.json", &cityjson(&["Bridge", "Road"]));
    assert_eq!(s.map().groups[0].name, ".city.json");
}

#[test]
fn a_layer_picked_from_a_zip_is_loose() {
    let path = zip("picked", &[("d/m.city.json", cityjson(&["Bridge", "Road"]))]);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path, "layer": "Road"})).unwrap();
    assert!(s.map().groups.is_empty() && s.map().layers.len() == 1);
    remove_test_dir(&path);
}

#[test]
fn a_hidden_group_holds_both_layers_of_the_model() {
    // What the flat and the tilted (extruded) drawing both read to leave a layer out.
    let mut s = Session::new(Project::default());
    add_text(&mut s, "town.city.json", &cityjson(&["Bridge", "Road"]));
    s.map_mut().groups[0].visible = false;
    assert_eq!(s.map().held_by_group(1.0).len(), 2);
}

fn model_file(tag: &str, name: &str, text: &str) -> String {
    let dir = std::env::temp_dir().join(format!("rustgis-citygroup-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path.display().to_string()
}

#[test]
fn a_model_with_one_drawn_layer_and_one_without_geometry_is_loose_and_keeps_the_name() {
    let mut model: Value = serde_json::from_str(&cityjson(&["Bridge", "Road"])).unwrap();
    model["CityObjects"]["o1"].as_object_mut().unwrap().remove("geometry");
    let mut s = Session::new(Project::default());
    s.run("layer.addDataText", &json!({"fileName": "m.city.json", "text": model.to_string(), "name": "Centre"})).unwrap();
    assert!(s.map().groups.is_empty(), "one layer is drawn: {:?}", s.map().groups);
    assert!(s.map().layer_by_name("Centre").is_some(), "the name goes to the drawn layer");
}

#[test]
fn a_model_by_path_with_or_without_a_crs_is_one_group() {
    let file = model_file("path", "town.city.json", &cityjson(&["Bridge", "Road"]));
    for params in [json!({"path": file}), json!({"path": file, "crs": "EPSG:4326"}), json!({"path": file, "stream": false})] {
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &params).unwrap();
        assert_eq!(s.map().groups.len(), 1, "{params}");
        assert_eq!(s.map().groups[0].name, "town");
    }
    remove_test_dir(&file);
}

#[test]
fn a_json_named_model_with_a_crs_and_a_citygml_in_an_xml_file_are_one_group() {
    let mut s = Session::new(Project::default());
    s.run("layer.addDataText", &json!({"fileName": "town.json", "text": cityjson(&["Bridge", "Road"]), "crs": "EPSG:4326"})).unwrap();
    assert_eq!(s.map().groups.len(), 1);
    assert_eq!(s.map().groups[0].name, "town");
    let mut s = Session::new(Project::default());
    add_text(&mut s, "town.xml", &citygml());
    assert_eq!(s.map().groups.len(), 1);
}

#[test]
fn a_name_goes_to_the_first_layer_in_a_zip_and_to_the_layer_picked() {
    let path = zip("named", &[("d/m.city.json", cityjson(&["Bridge", "Road"]))]);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path, "name": "Centre"})).unwrap();
    assert_eq!(s.map().groups[0].name, "m", "the zip's group is named by the model");
    assert!(s.map().layer_by_name("Centre").is_some());
    remove_test_dir(&path);
    let mut s = Session::new(Project::default());
    s.run(
        "layer.addDataText",
        &json!({"fileName": "m.city.json", "text": cityjson(&["Bridge", "Road"]), "layer": "Road", "name": "Centre"}),
    )
    .unwrap();
    assert!(s.map().groups.is_empty() && s.map().layer_by_name("Centre").is_some());
}

#[test]
fn other_files_of_several_layers_stay_ungrouped() {
    let gpx = r#"<gpx version="1.1"><wpt lat="1" lon="1"><name>a</name></wpt><rte><name>r</name><rtept lat="1" lon="1"/><rtept lat="2" lon="2"/></rte></gpx>"#;
    let mut s = Session::new(Project::default());
    add_text(&mut s, "walk.gpx", gpx);
    assert!(s.map().layers.len() >= 2 && s.map().groups.is_empty());
}

#[test]
fn the_result_names_the_group_and_redo_brings_it_back() {
    let mut s = Session::new(Project::default());
    let r = add_text(&mut s, "town.city.json", &cityjson(&["Bridge", "Road"]));
    assert_eq!(r["groups"], json!([r["group"]]));
    s.run("edit.undo", &Value::Null).unwrap();
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(s.map().groups.len(), 1);
    assert_eq!(s.map().groups[0].children.len(), 2);
}

#[test]
fn long_group_names_in_a_zip_are_said_once_with_their_count() {
    let long = |c: char| c.to_string().repeat(crate::cmd::layer::MAX_LAYER_NAME + 5);
    let path = zip(
        "longs",
        &[
            (&format!("{}.city.json", long('a')), cityjson(&["Bridge", "Road"])),
            (&format!("{}.city.json", long('b')), cityjson(&["Bridge", "Road"])),
        ],
    );
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path})).unwrap();
    let cuts: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ChangedCut)).collect();
    assert_eq!(cuts.len(), 1, "{cuts:?}");
    assert!(cuts[0].text.contains(" 2 "), "{cuts:?}");
    remove_test_dir(&path);
}

#[test]
fn a_city_gml_named_dot_city_dot_gml_is_named_without_the_city() {
    let mut s = Session::new(Project::default());
    add_text(&mut s, "Delft.city.gml", &citygml());
    assert_eq!(s.map().groups[0].name, "Delft");
}

#[test]
fn a_model_added_as_bytes_with_or_without_a_crs_is_one_group() {
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(cityjson(&["Bridge", "Road"]));
    for params in
        [json!({"fileName": "town.city.json", "data": data}), json!({"fileName": "town.city.json", "data": data, "crs": "EPSG:4326"})]
    {
        let mut s = Session::new(Project::default());
        s.run("layer.addDataBytes", &params).unwrap();
        assert_eq!(s.map().groups.len(), 1, "{params}");
        assert_eq!(s.map().groups[0].name, "town");
    }
}

#[test]
fn points_are_listed_before_polygons_in_a_mixed_model() {
    let mut model: Value = serde_json::from_str(&cityjson(&["Bridge", "Road"])).unwrap();
    model["CityObjects"]["o1"]["geometry"] = json!([{"type": "MultiPoint", "lod": "1", "boundaries": [0]}]);
    let mut s = Session::new(Project::default());
    add_text(&mut s, "town.city.json", &model.to_string());
    assert_eq!(s.map().groups.len(), 1);
    let kinds: Vec<_> = s.map().groups[0].children.iter().map(|id| s.map().layer(*id).unwrap().dataset.geometry_type).collect();
    assert_eq!(kinds, [rustgis_data::GeometryType::Point, rustgis_data::GeometryType::Polygon], "points over polygons");
}

#[cfg(unix)]
#[test]
fn a_backslash_in_a_unix_file_name_stays_in_the_group_name() {
    // A file of that name on disk (the text and bytes routes take a backslash for a separator, as
    // a browser's or Windows's name has it).
    let file = model_file("backslash", "north\\district.city.json", &cityjson(&["Bridge", "Road"]));
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": file})).unwrap();
    assert_eq!(s.map().groups[0].name, "north\\district");
    remove_test_dir(&file);
}
