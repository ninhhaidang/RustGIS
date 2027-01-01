//! The rows a GeoPackage holds more of than the layer does, curves or parts that weren't loaded
//! (`gpkg.not_whole`, #6170), in saved files.

use super::*;

const FIXTURE: &str = include_str!("../../../../schema/fixtures/geopackage_edit_link.rgis");
const NAME: &str = "gpkg-not-whole";

/// The fixture's project with `list` as its layer's `not_whole`, or without the key.
fn project(list: Option<Value>) -> Project {
    let mut file: Value = serde_json::from_str(FIXTURE).unwrap();
    file.as_object_mut().unwrap().remove("requires");
    let link = file["maps"][0]["layers"][0]["gpkg"].as_object_mut().unwrap();
    link.remove("not_whole");
    if let Some(list) = list {
        link.insert("not_whole".into(), list);
    }
    Project::from_json(&file.to_string()).unwrap()
}

/// What a saved file requires.
fn requires(text: &str) -> Vec<String> {
    let file: Value = serde_json::from_str(text).unwrap();
    file.get("requires").map(|names| serde_json::from_value(names.clone()).unwrap()).unwrap_or_default()
}

/// Whatever file carries the list requires `gpkg-not-whole`, so that an older reader, which would let a
/// merge and a save delete the only copy of a curve, refuses it by name. An empty list, and a project
/// saved before there was one, require nothing and read back as they were.
#[test]
fn only_rows_that_hold_more_need_a_newer_reader() {
    let dir = std::env::temp_dir().join(format!("rustgis-not-whole-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (list, wanted) in [(Some(json!([2])), true), (Some(json!([])), false), (None, false)] {
        let mut s = new_session(project(list.clone()));
        let link = s.map().layers[0].gpkg.clone();
        let text = s.project.saved_text(None).unwrap().0;
        let mut texts = vec![text.clone()];
        for (command, mut params, file) in [
            ("layer.save", json!({"layer": "Roads"}), "r.rgislyr"),
            ("map.save", json!({}), "m.rgismap"),
            ("project.saveAs", json!({}), "p.rgis"),
        ] {
            let path = dir.join(file);
            params["path"] = json!(path);
            s.run(command, &params).unwrap();
            texts.push(std::fs::read_to_string(&path).unwrap());
        }
        for (i, text) in texts.iter().enumerate() {
            let want: &[&str] = if wanted { &[NAME] } else { &[] };
            assert_eq!(requires(text), want, "file {i}, {list:?}");
            assert_eq!(text.contains("\"not_whole\""), list.is_some(), "file {i}, {list:?}");
        }
        assert_eq!(new_session(Project::from_json(&text).unwrap()).map().layers[0].gpkg, link);

        // A saved step that opens one of them from its text needs what the file does.
        for (command, text) in [("project.openText", &texts[0]), ("layer.addLayerFile", &texts[1]), ("map.import", &texts[2])] {
            let mut file: Value = serde_json::to_value(Project::default()).unwrap();
            file["tasks"] = json!([{"name": "T", "steps": [{"title": "S", "command": command, "params": {"text": text}}]}]);
            let saved = Project::from_json(&file.to_string()).unwrap().saved_text(None).unwrap().0;
            assert_eq!(requires(&saved).iter().any(|name| name == NAME), wanted, "{command}, {list:?}");
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();

    assert_eq!(requires(&project(Some(json!([2]))).saved_text(None).unwrap().0), requires(FIXTURE));
    let refused = Project::from_json(&FIXTURE.replace(NAME, "gpkg-of-a-later-release")).unwrap_err();
    assert!(refused.contains("gpkg-of-a-later-release"), "{refused}");
}
