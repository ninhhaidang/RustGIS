//! The Editing pane's snapping row sets the snapping modes beyond vertex, edge and end (#4876).
use egui::accesskit::Role;
use egui_kittest::kittest::Queryable;
use rustgis_ui_egui::RustGisApp;
use serde_json::json;

/// Each new mode has a checkbox that flips it, and only it.
#[test]
fn the_editing_pane_sets_each_new_snapping_mode() {
    let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
    app.run("ui.pane.editing", json!({})).unwrap();
    let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1800.0, 1000.0)).with_max_steps(64).build_ui_state(
        |ui, app: &mut RustGisApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..3 {
        h.step();
    }
    let was = h.state().session.map().editing.snapping;
    assert!(was.midpoint && was.intersection && was.center && was.quadrant && !was.geometric_center);
    for label in ["Midpoint", "Intersection", "Circle Center", "Quadrant", "Centroid"] {
        h.get_by_role_and_label(Role::CheckBox, label).click();
        for _ in 0..3 {
            h.step();
        }
    }
    let now = h.state().session.map().editing.snapping;
    assert!(!now.midpoint && !now.intersection && !now.center && !now.quadrant && now.geometric_center, "{now:?}");
    assert!(now.vertex && now.edge && now.end, "the older modes are as they were");
}
