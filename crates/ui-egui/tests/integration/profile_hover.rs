//! Moving the pointer along the Profile pane's chart reads the sample there and marks its place
//! on the map (#2329).
use egui_kittest::kittest::Queryable;
use rustgis_ui_egui::RustGisApp;
use serde_json::{Value, json};

fn harness(samples: Value) -> egui_kittest::Harness<'static, RustGisApp> {
    let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
    let grid = "ncols 2\nnrows 2\nxllcorner 0\nyllcorner 0\ncellsize 1\n30 30\n30 30\n";
    let raster = rustgis_engine::data::raster::ascii::read(grid, "Terrain", None).unwrap();
    app.session
        .map_mut()
        .add_raster("Terrain", rustgis_engine::map::RasterLayer::from_bytes(raster, "terrain.asc", grid.as_bytes().to_vec()));
    app.ws.profile = Some(json!({"length": 1000, "min": 30, "max": 40, "gain": 10, "loss": 0, "samples": samples}));
    app.run("ui.pane.profile", json!({})).unwrap();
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
    h
}

fn three_places() -> Value {
    json!([
        {"distance": 0, "lon": 0.5, "lat": 0.5, "elevation": 30},
        {"distance": 500, "lon": 1.0, "lat": 1.0, "elevation": 35},
        {"distance": 1000, "lon": 1.5, "lat": 1.5, "elevation": 40},
    ])
}

fn painted_text(h: &egui_kittest::Harness<'_, RustGisApp>) -> Vec<String> {
    fn collect(shape: &egui::Shape, text: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(t) => text.push(t.galley.text().to_string()),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, text)),
            _ => {}
        }
    }
    let mut text = Vec::new();
    h.output().shapes.iter().for_each(|s| collect(&s.shape, &mut text));
    text
}

/// The rings (circles stroked, not filled) the frame painted, as centre and radius.
fn painted_rings(h: &egui_kittest::Harness<'_, RustGisApp>) -> Vec<(egui::Pos2, f32)> {
    fn collect(shape: &egui::Shape, rings: &mut Vec<(egui::Pos2, f32)>) {
        match shape {
            egui::Shape::Circle(c) if c.fill == egui::Color32::TRANSPARENT && !c.stroke.is_empty() => rings.push((c.center, c.radius)),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, rings)),
            _ => {}
        }
    }
    let mut rings = Vec::new();
    h.output().shapes.iter().for_each(|s| collect(&s.shape, &mut rings));
    rings
}

fn marked_at(h: &egui_kittest::Harness<'_, RustGisApp>, lon: f64, lat: f64) -> bool {
    let at = h.state().lonlat_to_screen(lon, lat).expect("the place is on the map");
    painted_rings(h).iter().any(|(c, r)| (c.x - at.x).abs() < 1.0 && (c.y - at.y).abs() < 1.0 && (*r - 8.0).abs() < 0.01)
}

fn hover_chart(h: &mut egui_kittest::Harness<'_, RustGisApp>) {
    h.get_by_label("Elevation profile").hover();
    h.step();
    h.step();
}

#[test]
fn hovering_the_profile_reads_the_sample_and_marks_its_place_on_the_map() {
    let mut h = harness(three_places());
    assert!(!marked_at(&h, 1.0, 1.0), "a ring before any hover");
    hover_chart(&mut h);
    let text = painted_text(&h);
    assert!(text.iter().any(|s| s == "Distance 500 m · elevation 35 m"), "{text:?}");
    assert!(marked_at(&h, 1.0, 1.0), "no ring at the sample's place: {:?}", painted_rings(&h));
    // The pointer leaves the chart (for the ribbon): readout and ring go.
    h.event(egui::Event::PointerMoved(egui::pos2(300.0, 20.0)));
    h.step();
    h.step();
    assert!(!painted_text(&h).iter().any(|s| s.starts_with("Distance ")), "{:?}", painted_text(&h));
    assert!(!marked_at(&h, 1.0, 1.0));
}

#[test]
fn a_profile_sample_without_elevation_reads_no_data_and_still_marks_the_map() {
    let mut h = harness(json!([
        {"distance": 0, "lon": 0.5, "lat": 0.5, "elevation": 30},
        {"distance": 500, "lon": 1.0, "lat": 1.0, "elevation": null},
        {"distance": 1000, "lon": 1.5, "lat": 1.5, "elevation": 40},
    ]));
    hover_chart(&mut h);
    let text = painted_text(&h);
    assert!(text.iter().any(|s| s == "Distance 500 m · elevation no data"), "{text:?}");
    assert!(marked_at(&h, 1.0, 1.0));
}

#[test]
fn a_profile_without_places_reads_but_marks_nothing() {
    let mut h = harness(json!([
        {"distance": 0, "elevation": 30},
        {"distance": 500, "elevation": 35},
        {"distance": 1000, "elevation": 40},
    ]));
    hover_chart(&mut h);
    assert!(painted_text(&h).iter().any(|s| s == "Distance 500 m · elevation 35 m"));
    assert!(painted_rings(&h).iter().all(|(_, r)| (*r - 8.0).abs() > 0.01), "{:?}", painted_rings(&h));
}

fn steps(h: &mut egui_kittest::Harness<'_, RustGisApp>) {
    for _ in 0..4 {
        h.step();
    }
}

#[test]
fn closing_the_pane_while_hovering_takes_the_ring_off_the_map() {
    let mut h = harness(three_places());
    hover_chart(&mut h);
    assert!(marked_at(&h, 1.0, 1.0));
    // A shortcut closes the pane while the pointer rests where the chart was.
    h.state_mut().run("ui.pane.profile", json!({})).unwrap();
    steps(&mut h);
    assert!(h.state().ws.profile_cursor.is_none());
    assert!(!marked_at(&h, 1.0, 1.0), "the ring stayed after the pane closed");
    assert!(!painted_text(&h).iter().any(|s| s.starts_with("Distance ")));
}

/// The window is drawn after the map in a frame, so the map marks what the last frame's window set.
#[test]
fn a_profile_in_a_window_of_its_own_marks_the_map_and_the_ring_goes_with_the_pointer() {
    let mut h = harness(three_places());
    h.state_mut().run("ui.pane.window", json!({"pane": "Profile", "detached": true})).unwrap();
    steps(&mut h);
    hover_chart(&mut h);
    steps(&mut h);
    assert!(marked_at(&h, 1.0, 1.0), "no ring while the window is hovered: {:?}", painted_rings(&h));
    h.event(egui::Event::PointerMoved(egui::pos2(300.0, 20.0)));
    steps(&mut h);
    assert!(h.state().ws.profile_cursor.is_none());
    assert!(!marked_at(&h, 1.0, 1.0), "the ring stayed after the pointer left the window");
}
