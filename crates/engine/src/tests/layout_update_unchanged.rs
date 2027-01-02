//! A `layout.update` that changes nothing leaves no Undo step.

use super::*;

/// A world layout and the id of its legend.
fn laid_out() -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id.into();
    (s, legend)
}

#[test]
fn an_update_that_changes_nothing_leaves_no_undo_step() {
    let (mut s, legend) = laid_out();
    let e = s.project.layouts[0].element(legend as u32).unwrap();
    let (x, w) = (e.x, e.w);
    s.mark_saved();
    for (what, params) in [
        ("only the element", json!({"element": legend})),
        // The template's legend already has the default title and ink, so these nulls change nothing.
        ("nulls on defaults", json!({"element": legend, "title": null, "color": null})),
        ("the position it has", json!({"element": legend, "x": x, "w": w})),
    ] {
        let depth = s.undo_depth();
        s.run("layout.update", &params).unwrap();
        assert_eq!(s.undo_depth(), depth, "{what}");
        assert!(!s.dirty(), "{what} left the project unsaved");
    }
}

/// An update that changes nothing, after an Undo, keeps Redo: it is no edit.
#[test]
fn an_unchanged_update_keeps_redo() {
    let (mut s, legend) = laid_out();
    s.run("layout.update", &json!({"element": legend, "title": "Key"})).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    s.run("layout.update", &json!({"element": legend})).unwrap();
    s.run("edit.redo", &Value::Null).unwrap();
    let e = s.project.layouts[0].element(legend as u32).unwrap();
    assert_eq!(serde_json::to_value(&e.kind).unwrap()["Legend"]["title"], json!("Key"));
}

#[test]
fn an_update_that_changes_something_still_leaves_one_undo_step() {
    let (mut s, legend) = laid_out();
    let before = s.project.layouts[0].clone();
    let depth = s.undo_depth();
    s.run("layout.update", &json!({"element": legend, "title": "Key", "x": 3.0})).unwrap();
    assert_eq!(s.undo_depth(), depth + 1);
    assert_ne!(s.project.layouts[0], before);
    // The same values again change nothing now.
    s.run("layout.update", &json!({"element": legend, "title": "Key", "x": 3.0})).unwrap();
    assert_eq!(s.undo_depth(), depth + 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project.layouts[0], before);
}

/// A session whose project waits for a raster's system to be taken by its next step, and the id of
/// its legend, placed at `legend_x` first when given.
fn waiting_for_a_raster(legend_x: Option<f64>) -> (Session, u64) {
    let lv95 = rustgis_data::raster::Crs::Epsg(2056);
    let mut s = Session::new(Project::default());
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let legend: u64 = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id.into();
    if let Some(x) = legend_x {
        s.run("layout.update", &json!({"element": legend, "x": x})).unwrap();
    }
    s.run("project.coordinateSystem", &json!({"fromFirstLayer": true})).unwrap();
    let gt = rustgis_data::raster::GeoTransform { origin_x: 2_600_000.0, origin_y: 1_200_000.0, pixel_width: 10.0, pixel_height: -10.0 };
    let r = rustgis_data::raster::Raster::new(
        "dem",
        2,
        2,
        vec![vec![1.0; 4]],
        gt,
        lv95,
        None,
        rustgis_data::raster::ColorHint::Gray,
        "Float32",
    )
    .unwrap();
    let spec = *s.registry.get("layer.addData").unwrap();
    let watch = crate::cmd::project::first_layer_watch(&s, &spec).unwrap();
    let mut layer = rustgis_map::RasterLayer::from_path(r, "dem.tif");
    let pixels = layer.data.take();
    s.map_mut().add_raster("dem", layer);
    crate::cmd::project::take_first_layer_system(&mut s, &watch);
    let id = s.map().layer_by_name("dem").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().data = pixels;
    (s, legend)
}

/// A project that takes its system from its first layer adopts it in the step of the next command
/// that changes it (#3253): an update that changes nothing left no step to hold it, so it is
/// taken as any other update does.
#[test]
fn an_unchanged_update_still_takes_the_system_a_raster_is_waiting_to_give() {
    let lv95 = rustgis_data::raster::Crs::Epsg(2056);
    let (mut s, legend) = waiting_for_a_raster(None);
    s.mark_saved();
    let depth = s.undo_depth();
    s.run("layout.update", &json!({"element": legend})).unwrap();
    assert_eq!(s.project.coordinate_system, Some(lv95));
    assert!(s.dirty());
    assert_eq!(s.undo_depth(), depth + 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project.coordinate_system, None);
}

/// The same for `layout.align`, which shares the rule: a call that moves nothing keeps its step to hold it.
#[test]
fn an_align_that_moves_nothing_still_takes_the_system_a_raster_is_waiting_to_give() {
    let lv95 = rustgis_data::raster::Crs::Epsg(2056);
    let (mut s, legend) = waiting_for_a_raster(Some(0.0));
    s.mark_saved();
    let depth = s.undo_depth();
    s.run("layout.align", &json!({"elements": [legend], "to": "left", "relativeTo": "page"})).unwrap();
    assert_eq!(s.project.coordinate_system, Some(lv95));
    assert_eq!(s.undo_depth(), depth + 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project.coordinate_system, None);
}
