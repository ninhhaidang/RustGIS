//! Features a file's system can't place in longitude/latitude are kept as the file holds them and
//! said as a `dropped.geometry` loss, so `--strict`, Python and MCP see it (#4200); a file whose
//! features all place says nothing of it.

use crate::common::credit_fixture::Dir;
use crate::common::new_session;
use rustgis_engine::Project;
use serde_json::json;

/// A UTM 17N point collection of `at` places, as GeoJSON text.
fn geojson(at: &[&str]) -> String {
    let features: Vec<String> =
        at.iter().map(|c| format!(r#"{{"type":"Feature","properties":{{}},"geometry":{{"type":"Point","coordinates":{c}}}}}"#)).collect();
    format!(
        r#"{{"type":"FeatureCollection","crs":{{"type":"name","properties":{{"name":"EPSG:32617"}}}},"features":[{}]}}"#,
        features.join(",")
    )
}

/// The `dropped.geometry` notices of adding `text` as a file, as their texts.
fn losses_of_adding(name: &str, text: &str) -> Vec<String> {
    let dir = Dir::new("unplaced-read-coded");
    let path = dir.0.join(name);
    std::fs::write(&path, text).unwrap();
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    s.notices_since(mark).iter().filter(|n| n.loss().is_some_and(|l| l.spec().id == "dropped.geometry")).map(|n| n.text.clone()).collect()
}

#[test]
fn a_file_with_places_its_system_cant_give_says_a_coded_loss() {
    let said = losses_of_adding("far.geojson", &geojson(&["[500000,4649776]", "[1e9,0]", "[500100,4649776]"]));
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("can't be given in longitude/latitude"), "{said:?}");
    let clean = losses_of_adding("near.geojson", &geojson(&["[500000,4649776]", "[500100,4649776]"]));
    assert!(clean.is_empty(), "{clean:?}");
}
