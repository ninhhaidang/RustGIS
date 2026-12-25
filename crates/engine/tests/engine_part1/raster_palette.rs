use super::*;
use rustgis_data::loss::LossCode;
use rustgis_map::raster::{RasterRenderer, RasterStyle};

#[test]
fn palette_loss_project_reopens_with_adjustments_and_one_typed_notice() {
    let text = include_str!("../../../../schema/fixtures/raster_colormap_fallback.rgis");
    let saved: Value = serde_json::from_str(text).unwrap();
    let mut expected: RasterStyle = serde_json::from_value(saved["maps"][0]["layers"][0]["raster"]["style"].clone()).unwrap();
    let mut s = crate::common::new_session(Project::default());
    s.run("project.openText", &json!({"text": text})).unwrap();
    s.notice_landed_rasters();
    let layer = &s.map().layers[0];
    let raster = layer.raster.as_ref().unwrap();
    expected.renderer = RasterStyle::default_for(raster.preview_ok("test fixture").unwrap()).renderer;
    assert!(!matches!(expected.renderer, RasterRenderer::Colormap { .. }));
    assert_eq!(raster.style, expected);
    let losses =
        |s: &Session| s.notices.iter().filter(|n| n.loss() == Some(LossCode::ChangedRepaired) && n.text.contains("colour table")).count();
    assert_eq!(losses(&s), 1, "{:?}", s.notices);
    s.notice_landed_rasters();
    assert_eq!(losses(&s), 1, "redraw must not repeat the fallback notice");
    let saved_again = serde_json::to_string(&s.project).unwrap();
    let mut reopened = crate::common::new_session(Project::from_json(&saved_again).unwrap());
    reopened.notice_landed_rasters();
    assert_eq!(reopened.map().layers[0].raster.as_ref().unwrap().style, expected);
    assert_eq!(losses(&reopened), 0, "the saved fallback is valid and loses nothing on reopening");
}
