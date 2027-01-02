//! Source input validation and project summaries for streamed layers.

use crate::common::layer_fixtures::las_bytes;
use crate::common::{isolate, new_session};
use rustgis_engine::Project;
use serde_json::json;

/// A layer read in place counts only the features loaded, and says so (#3386).
#[test]
fn project_info_counts_a_filtered_streamed_layer_by_what_is_loaded() {
    isolate();
    let dir = std::env::temp_dir().join(format!("rustgis-shown-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let pts: Vec<(f64, f64, f64, u8)> = (0..200).map(|i| (10.0 + f64::from(i) / 200.0, 50.5, 300.0, 2)).collect();
    let path = dir.join("scan.las");
    std::fs::write(&path, las_bytes(&pts)).unwrap();
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    s.run("layer.definitionQuery", &json!({"layer": "scan", "where": "z > 100"})).unwrap();
    let info = s.run("info.project", &json!({"nameFilter": "scan"})).unwrap();
    let scan = &info["layers"][0];
    assert_eq!((&scan["features"], &scan["streamed"]), (&json!(200), &json!(true)), "{scan}");
    // Nothing is loaded yet, so counting the loaded rows differs from counting the file's.
    assert!(scan["loaded"].as_u64() < scan["features"].as_u64(), "{scan}");
    assert_eq!((&scan["shown"], &scan["shownOf"]), (&scan["loaded"], &json!("loaded")), "{scan}");
    assert!(scan.get("shownExtent").is_some(), "{scan}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn bytes_required_parameters_distinguish_missing_and_invalid() {
    use rustgis_data::error::ErrorCode::{InvalidParameter, MissingParameter};
    let mut session = new_session(Project::default());
    for (params, code, detail) in [
        (json!({}), MissingParameter, "fileName is required"),
        (json!({"fileName": null}), InvalidParameter, "fileName must be a string"),
        (json!({"fileName": 7}), InvalidParameter, "fileName must be a string"),
        (json!({"fileName": "points.geojson"}), MissingParameter, "data is required"),
        (json!({"fileName": "points.geojson", "data": null}), InvalidParameter, "data must be a base64 string"),
        (json!({"fileName": "points.geojson", "data": []}), InvalidParameter, "data must be a base64 string"),
    ] {
        assert_eq!(session.run("layer.addDataBytes", &params).unwrap_err(), code.message(detail));
    }
}

#[test]
fn uploaded_and_text_file_names_require_a_usable_leaf() {
    use rustgis_data::error::ErrorCode::InvalidParameter;
    let mut session = new_session(Project::default());
    for name in ["", "  ", "/", "\\", "/\\/", ".", "..", "folder/.", "folder/..", "folder/", "folder\\"] {
        for command in ["layer.addDataBytes", "layer.addDataText"] {
            // Filename validation still precedes the missing content check.
            let error = session.run(command, &json!({"fileName": name})).unwrap_err();
            assert_eq!(error, InvalidParameter.message("fileName must have a usable file name"), "{command}: {name:?}");
        }
    }
}

#[test]
fn accepted_upload_names_and_contents_reach_the_reader() {
    use base64::Engine;
    use rustgis_data::error::ErrorCode;
    let text =
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[12,34]}}]}"#;
    for name in ["points.geojson", " /folder/points.geojson ", "C:\\folder\\points.geojson"] {
        for command in ["layer.addDataBytes", "layer.addDataText"] {
            let mut session = new_session(Project::default());
            let params = json!({"fileName": name, "data": base64::engine::general_purpose::STANDARD.encode(text), "text": text});
            session.run(command, &params).unwrap();
            assert_eq!(session.map().layers.len(), 1);
        }
    }
    let mut session = new_session(Project::default());
    let id = session.download_started();
    assert!(session.download_landed(id, text.as_bytes().to_vec()));
    // Download names come from the URL/content, not the upload's fileName parameter.
    session.run("layer.addDownload", &json!({"id": id, "url": "https://example.org/points.geojson", "fileName": ".."})).unwrap();
    assert_eq!(session.map().layers.len(), 1);
    let mut session = new_session(Project::default());
    for data in ["", "%%%"] {
        let error = session.run("layer.addDataBytes", &json!({"fileName": "points.geojson", "data": data})).unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), None, "{error}");
        assert!(!error.contains("is required"), "{error}");
    }
}
