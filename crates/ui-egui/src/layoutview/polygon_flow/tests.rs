use super::*;
use rustgis_engine::{Session, sample};

#[test]
fn copy_and_move_leave_frame_untouched() {
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"template":"blank"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let id = app
        .run("layout.addFrame", json!({"shape":"polygon","points":[[0,0],[1,0],[0.4,0.5],[1,1],[0,1]],"x":15,"y":10,"w":100,"h":80}))
        .unwrap()["element"]
        .as_u64()
        .unwrap() as u32;
    let page = &app.session.project.layouts[li];
    let frame = page.element(id).unwrap().clone();
    let mut d = Draft::new(page.instance_id());
    d.points = copied(&frame).unwrap();
    assert_eq!(d.points[2], (55., 50.));
    commit(&mut app, li, None, d.boundary().unwrap());
    let text = app.layout.selected.unwrap();
    assert_ne!(text, id);
    d.edit(app.session.project.layouts[li].element(text).unwrap());
    d.points[2].0 = 24.;
    let b = d.boundary().unwrap();
    app.layout.flow = Some(d);
    commit(&mut app, li, Some(text), b);
    let page = &app.session.project.layouts[li];
    assert_eq!(page.element(id), Some(&frame));
    assert_eq!(page.elements.len(), 2);
    assert_eq!(copied(page.element(text).unwrap()).unwrap()[2], (24., 50.));
}

#[test]
fn save_reopen_edit_undo_redo_export_import_and_clear() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("one.rgis");
    let layout = tmp.path().join("one.rgislayout");
    let mut s = Session::new(sample::world_project());
    s.run("layout.new", &json!({"template":"blank"})).unwrap();
    let li = s.active_layout.unwrap();
    let ring = json!([[0, 0], [1, 0], [0.7, 0.5], [1, 1], [0, 1]]);
    let full = "Café β\n\n".repeat(300);
    let id = s
        .run(
            "layout.addElement",
            &json!({"kind":"text","text":full,"size":11,"align":"justify","italic":true,"flowPolygon":ring,"w":40,"h":18}),
        )
        .unwrap()["element"]
        .clone();
    assert!(s.notices.iter().any(|n| n.text.contains("unplaced word")));
    for ext in ["png", "pdf", "svg"] {
        let to = tmp.path().join(format!("overflow.{ext}"));
        let err = s.run("layout.export", &json!({"layout":li,"path":to,"dpi":96})).unwrap_err();
        assert!(err.contains("unplaced word"), "{err}");
        assert!(!to.exists());
    }
    let before = s.project.layouts[li].clone();
    s.run("project.saveAs", &json!({"path":path})).unwrap();
    drop(s);
    let mut s = Session::new(Default::default());
    s.run("project.open", &json!({"path":path})).unwrap();
    assert_eq!(s.project.layouts[li], before);
    let new = json!([[0, 0], [1, 0], [0.4, 0.5], [1, 1], [0, 1]]);
    s.run("layout.update", &json!({"layout":li,"element":id,"flowPolygon":new,"text":"Edited β","w":90,"h":70})).unwrap();
    let after = s.project.layouts[li].clone();
    assert_ne!(after, before);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.project.layouts[li], before);
    s.run("edit.redo", &json!({})).unwrap();
    assert_eq!(s.project.layouts[li], after);
    s.run("project.save", &json!({})).unwrap();
    drop(s);
    let mut s = Session::new(Default::default());
    s.run("project.open", &json!({"path":path})).unwrap();
    assert_eq!(s.project.layouts[li], after);
    s.run("layout.save", &json!({"layout":li,"path":layout})).unwrap();
    let mut saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&layout).unwrap()).unwrap();
    assert_eq!(saved["format"], 2);
    assert!(saved["requires"].as_array().unwrap().contains(&json!("layout-text-polygon")));
    assert_eq!(saved["elements"][0]["kind"]["Text"]["text"], "Edited β");
    s.run("layout.import", &json!({"path":layout})).unwrap();
    assert_eq!(s.project.layouts.last().unwrap().elements, after.elements);
    s.run("report.new", &json!({"layer":"Cities","name":"R"})).unwrap();
    s.run("report.existingTemplate", &json!({"report":"R","text":saved.to_string()})).unwrap();
    assert_eq!(s.project.layouts.last().unwrap().elements, after.elements);
    saved["requires"] = json!(["future-text"]);
    assert!(s.run("layout.import", &json!({"text":saved.to_string()})).unwrap_err().contains("future-text"));
    saved["requires"] = json!(["layout-text-polygon"]);
    for bad in [
        json!([]),
        json!([[0, 0], [1, 1], [0, 1], [1, 0]]),
        json!([[0, 0], [2, 0], [0, 1]]),
        json!([[0, 0], [0, 0], [0, 1]]),
        json!([[0, 0], [0, 0.5], [0, 1]]),
        json!(vec![[0, 1]; 130]),
    ] {
        saved["elements"][0]["kind"]["Text"]["flowPolygon"] = bad.clone();
        assert!(s.run("layout.import", &json!({"text":saved.to_string()})).is_err());
        assert!(s.run("layout.update", &json!({"layout":li,"element":id,"flowPolygon":bad})).is_err());
        assert_eq!(s.project.layouts[li], after);
    }
    s.run("layout.update", &json!({"layout":li,"element":id,"flowPolygon":null})).unwrap();
    let plain = serde_json::to_string(&s.project.layouts[li]).unwrap();
    assert!(!plain.contains("flowPolygon") && plain.contains("Edited β"));
}
#[test]
fn bend_beside_map_preview_placement_export_and_undo() {
    let mut s = Session::new(sample::world_project());
    s.run("layout.new", &json!({"template":"blank","width":210,"height":135})).unwrap();
    let li = s.active_layout.unwrap();
    s.run("layout.addFrame", &json!({"shape":"polygon","points":[[0.32,0],[1,0],[1,1],[0.32,1],[0,0.5]],"x":85,"y":30,"w":116,"h":92}))
        .unwrap();
    s.run("layout.addElement", &json!({"kind":"text","text":"The Atlantic basin","bold":true,"x":9,"y":8,"size":24,"w":180,"h":15}))
        .unwrap();
    let source = "The Atlantic stretches from the Arctic to the Southern Ocean. Follow its eastern edge from the fjords of Norway to the Gulf of Guinea. Across the water, the coast of Brazil curves toward the same gulf.\n\nBeneath these waters, a ridge runs down the middle of the ocean. In Iceland its peaks rise above sea level. Farther south, volcanic islands mark its path through the Azores.\n\nTrace a parallel west from Dakar to the Caribbean. The route crosses warm surface currents and the trade winds that once carried sailing ships across the basin.";
    s.run("layout.addElement",&json!({"layout":li,"kind":"text","text":source,"x":9,"y":27,"w":109,"h":98,"size":12,"literal":true,"flowPolygon":[[0,0],[1,0],[0.65,0.5],[1,1],[0,1]]})).unwrap();
    let preview = s.project.layouts[li].clone();
    assert_eq!(preview.elements.len(), 3);
    assert_eq!(preview.hit(90., 76.), Some(preview.elements[0].id), "click through the notch to the map");
    assert_eq!(preview.hit(70., 76.), Some(preview.elements[2].id));
    assert!(!s.notices.iter().any(|n| n.text.contains("unplaced word")));
    let (image, _) = rustgis_engine::render::layout::render_preview(&preview, &mut s.project.maps, 120., &Default::default()).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for ext in ["png", "pdf", "svg"] {
        let path = dir.join(format!("atlantic.{ext}"));
        s.run("layout.export", &json!({"layout":li,"path":path,"dpi":120})).unwrap();
        let bytes = std::fs::read(path).unwrap();
        assert!(bytes.len() > 1000);
        if ext == "png" {
            let png = image::load_from_memory(&bytes).unwrap().to_rgba8();
            assert_eq!(png.dimensions(), (image.width(), image.height()));
            // The entire left column is clear of the map at every height.
            let stride = image.width() as usize * 4;
            for (a, b) in image.data().chunks_exact(stride).zip(png.as_raw().chunks_exact(stride)) {
                assert!(a[..stride / 3] == b[..stride / 3]);
            }
        }
        if ext == "svg" {
            let svg = String::from_utf8(bytes).unwrap();
            assert!(svg.contains("The Atlantic stretches") && svg.contains("basin."));
            assert!(svg.matches("<text ").count() > 8);
        }
    }
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.project.layouts[li].elements.len(), 2);
}
#[test]
fn sketch_and_drag_reflow_on_page() {
    use egui::{Event, Modifiers, PointerButton};
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"template":"blank","width":160,"height":110})).unwrap();
    let li = app.session.active_layout.unwrap();
    let draft = Draft::new(app.session.project.layouts[li].instance_id());

    app.layout.flow = Some(draft);
    let mut fonts = false;
    let mut h = egui_kittest::Harness::builder().with_size(vec2(800., 600.)).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            if !fonts {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                fonts = true;
                return;
            }
            crate::layoutview::show(app, ui);
        },
        app,
    );
    h.run_steps(3);
    let (page, s) = h.state().layout.drag_page.unwrap();
    let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    for q in [(10., 10.), (110., 10.), (30., 25.), (110., 90.), (10., 90.)] {
        let p = to_screen(page, s, q);
        for e in [Event::PointerMoved(p), button(p, true), button(p, false)] {
            h.event(e);
            h.step();
        }
    }

    let mut d = Draft::new(h.state().session.project.layouts[li].instance_id());
    d.points.clone_from(&h.state().layout.flow.as_ref().unwrap().points);
    assert_eq!(d.points.len(), 5);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    let app = h.state_mut();
    assert!(app.layout.flow.is_none(), "Enter finishes without the Format pane");
    let id = app.layout.selected.unwrap();
    app.run("layout.update", json!({"element":id,"text":"A paragraph inside a bend."})).unwrap();
    d.edit(app.session.project.layouts[li].element(id).unwrap());
    app.layout.flow = Some(d);
    let p = to_screen(page, s, (30., 25.));
    let end = to_screen(page, s, (103., 25.));
    for e in [Event::PointerMoved(p), button(p, true), Event::PointerMoved(end), button(end, false)] {
        h.event(e);
        h.step();
    }
    let app = h.state_mut();
    let d = app.layout.flow.as_ref().unwrap();
    assert!((d.points[2].0 - 103.).abs() < 0.1);
    let before = app.session.project.layouts[li].clone();
    let mut shown = Cow::Borrowed(&before);
    apply(&mut shown, preview(&app.layout, li, &before));
    assert_ne!(before.elements, shown.elements);
    let stale = d.boundary().unwrap();
    app.run("layout.update", json!({"element":id,"x":45})).unwrap();
    let moved = app.session.project.layouts[li].clone();
    assert_ne!(moved, before);
    commit(app, li, Some(id), stale);
    assert!(app.layout.flow.is_none());
    assert_eq!(app.session.project.layouts[li], moved);
}

#[test]
fn invalid_boundary_edits_drop_the_cached_preview() {
    let mut app = RustGisApp::with_sample();
    app.run("layout.new", json!({"template":"blank"})).unwrap();
    let li = app.session.active_layout.unwrap();
    let id = app.run("layout.addElement", json!({"kind":"text","text":"Test","flowPolygon":[[0,0],[1,0],[1,1],[0,1]]})).unwrap()["element"]
        .as_u64()
        .unwrap() as u32;
    let mut page = app.session.project.layouts[li].clone();
    let mut d = Draft::new(page.instance_id());
    d.edit(page.element(id).unwrap());
    app.layout.flow = Some(d);
    app.layout.selected = Some(id);
    assert!(active(&app.layout, &page));
    let original = page.clone();
    page.element_mut(id).unwrap().x += 4.;
    assert!(!active(&app.layout, &page));
    page = original.clone();
    if let ElementKind::Text { flow_polygon, .. } = &mut page.element_mut(id).unwrap().kind {
        *flow_polygon = Some(FlowPolygon::new(vec![(0., 0.), (1., 0.), (0., 1.)]).unwrap());
    }
    assert!(!active(&app.layout, &page));
    page = original;
    page.element_mut(id).unwrap().anchor = Some(rustgis_engine::map::layout::Anchor { frame: 2, lon: 0., lat: 0. });
    assert!(!active(&app.layout, &page));
    page.element_mut(id).unwrap().anchor = None;
    if let ElementKind::Text { rotation, .. } = &mut page.element_mut(id).unwrap().kind {
        *rotation = 30.;
    }
    assert!(!active(&app.layout, &page));
    app.layout.selected = None;
    app.layout.key = Some((0, li, [100, 100], 0, 0, 0));
    let mut h = egui_kittest::Harness::builder().build_ui_state(
        move |ui, app: &mut RustGisApp| {
            controls(app, ui, li, &page);
        },
        app,
    );
    h.run_steps(2);
    assert!(!h.state().layout.drawing_text());
    assert!(h.state().layout.key.is_none());
}

#[test]
fn inset_edits_refit_only_outside_the_saved_box() {
    let mut d = Draft::new(1);
    let ring = FlowPolygon::new(vec![(0.1, 0.), (0.9, 0.), (0.5, 1.)]).unwrap();
    d.target = Some((1, Boundary { x: 10., y: 10., w: 80., h: 60., ring }));
    d.points = vec![(20., 10.), (82., 10.), (50., 70.)];
    let inside = d.boundary().unwrap();
    assert_eq!((inside.x, inside.y, inside.w, inside.h), (10., 10., 80., 60.));
    assert_eq!(inside.ring.points()[0], (0.125, 0.));
    d.points[0].0 = 2.;
    let outside = d.boundary().unwrap();
    assert_eq!((outside.x, outside.y, outside.w, outside.h), (2., 10., 80., 60.));
    assert_eq!(outside.ring.points()[0], (0., 0.));
}
