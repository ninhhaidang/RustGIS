use super::case_folded_fixture;
use serde_json::json;

#[test]
fn repair_source_refuses_to_redirect_a_label_guide_to_a_case_twin() {
    let dir = std::env::temp_dir().join(format!("rustgis-fold-guide-{}", std::process::id()));
    let (mut session, id, mut data) = case_folded_fixture(&dir, rustgis_data::FieldType::Text);
    let labels = &mut session.map_mut().layer_mut(id).unwrap().labels;
    labels.enabled = true;
    labels.default.by.text = Some("'Stop'".into());
    labels.default.guide = Some(rustgis_map::LabelGuide { layer: "Routes".into(), field: Some("KEEP".into()) });
    data.fields.remove(0);
    data.features.edit_rows(|rows| {
        for row in rows.iter_mut() {
            row.attrs.remove(0);
        }
    });
    let path = dir.join("alternate.fgb");
    std::fs::write(&path, rustgis_data::source::fgb::write(&data).unwrap()).unwrap();
    let error = session.run("layer.repairSource", &json!({"layer":id,"path":path})).unwrap_err();
    assert!(error.contains("`KEEP` becomes `keep`"), "{error}");
    assert_eq!(session.map().layer(id).unwrap().dataset.fields.len(), 2);
    std::fs::remove_dir_all(dir).ok();
}
