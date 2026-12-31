//! Presentation slide presets (#3860), using the existing page dimensions.
use super::*;
use rustgis_map::layout::{ElementKind, Layout};

const SLIDES: [(&str, f64); 2] = [("slide-16x9", 16.0 / 9.0), ("slide-4x3", 4.0 / 3.0)];

fn dimensions(l: &Layout, ratio: f64) {
    assert!((l.height - 190.5).abs() < 1e-9);
    assert!((l.width / l.height - ratio).abs() < 1e-9, "{} × {}", l.width, l.height);
}

fn publish_slide(s: &mut Session, profile: &str, extra: Value) -> Value {
    let mut p = json!({"profile": profile, "extent": [-2.0, -2.0, 2.0, 2.0], "title": "A slide", "subtitle": "A map for a talk", "sources": ["Synthetic data"]});
    p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    s.run("layout.publication", &p).unwrap_or_else(|e| panic!("{profile} {extra}: {e}"))
}

#[test]
fn slide_page_presets_work_in_new_and_page_and_undo() {
    for (id, ratio) in SLIDES {
        let mut s = world();
        s.run("layout.new", &json!({"page": id, "template": "blank"})).unwrap();
        dimensions(s.project.layouts.last().unwrap(), ratio);
        s.run("layout.page", &json!({"page": "a4", "orientation": "portrait"})).unwrap();
        s.run("layout.page", &json!({"page": id})).unwrap();
        dimensions(s.project.layouts.last().unwrap(), ratio);
        s.run("edit.undo", &Value::Null).unwrap();
        assert_eq!((s.project.layouts.last().unwrap().width, s.project.layouts.last().unwrap().height), (210.0, 297.0));
        let e = s.run("layout.page", &json!({"page": id, "orientation": "portrait"})).unwrap_err();
        assert!(e.contains("landscape"), "{e}");
    }
}

#[test]
fn slide_publication_profiles_are_fixed_landscape_and_default_to_panel() {
    for (id, ratio) in SLIDES {
        let mut s = world();
        let r = publish_slide(&mut s, id, json!({}));
        assert_eq!(r["profile"], id);
        assert_eq!(r["style"], "panel");
        dimensions(s.project.layouts.last().unwrap(), ratio);
        let profiles = &rustgis_engine::cmd::layout::PUBLICATION_PROFILES;
        assert!(profiles.iter().any(|p| p.id == id && p.sheet));
        assert!(!profiles.iter().any(|p| p.id == format!("{id}-portrait") || p.id == format!("{id}-landscape")));
        let count = s.project.layouts.len();
        s.run("edit.undo", &Value::Null).unwrap();
        assert_eq!(s.project.layouts.len(), count - 1);
    }
}

#[test]
fn slide_publications_fit_every_style_and_keep_presentation_text_sizes() {
    for (id, ratio) in SLIDES {
        for style in rustgis_engine::cmd::layout::PUBLICATION_STYLES.iter().map(|(id, _)| *id).chain(["mosaic"]) {
            let mut s = world();
            let mut p = json!({"style": style});
            if style == "mosaic" {
                p["panels"] = json!([{"extent": [-1.0, -1.0, 1.0, 1.0], "label": "Detail"}]);
            }
            let r = publish_slide(&mut s, id, p);
            assert_eq!(r["style"], style);
            let l = s.project.layouts.last().unwrap();
            dimensions(l, ratio);
            for e in &l.elements {
                assert!(
                    e.x >= -1e-6 && e.y >= -1e-6 && e.x + e.w <= l.width + 1e-6 && e.y + e.h <= l.height + 1e-6,
                    "{id} {style}: {} off page at ({}, {}, {}, {})",
                    e.name,
                    e.x,
                    e.y,
                    e.w,
                    e.h
                );
                if let ElementKind::Text { size, .. } = &e.kind {
                    assert!(*size >= 12.0, "{id} {style}: {} is only {size} pt", e.name);
                    if e.name == "Title" {
                        assert!((28.0..=32.0).contains(size), "{id} {style}: title {size} pt");
                    }
                }
            }
            let frame = l.elements.iter().find(|e| e.name == "Map Frame").unwrap();
            assert!(frame.w >= 60.0 && frame.h >= 40.0, "{id} {style}: map {} × {}", frame.w, frame.h);
            let ElementKind::MapFrame { grid: Some(grid), scale, .. } = &frame.kind else { panic!("no grid") };
            // Reserve A4's 9/6 mm label strips in proportion to the actual grid font, not margins.
            let text_scale = grid.label_size / rustgis_map::layout::GRID_LABEL_PT;
            let extent = rustgis_geom::Extent::new(-2.0, -2.0, 2.0, 2.0);
            let fits =
                rustgis_map::layout::fit_scale(s.map(), &extent, frame.w - 18.0 * text_scale, frame.h - 12.0 * text_scale).unwrap().1;
            assert!(*scale >= fits * (1.0 - 1e-9), "{id} {style}: grid labels cover the area at 1:{scale}; need 1:{fits}");
        }
    }
}

#[test]
fn slide_canvas_does_not_shrink_to_a_wide_map() {
    for (id, ratio) in SLIDES {
        for style in ["panel", "editorial"] {
            let mut s = world();
            publish_slide(&mut s, id, json!({"style": style, "extent": [-40.0, -2.0, 40.0, 2.0]}));
            dimensions(s.project.layouts.last().unwrap(), ratio);
        }
    }
}

#[test]
fn slide_defaults_do_not_change_existing_paper_profiles() {
    let mut s = world();
    let r = s.run("layout.publication", &json!({"profile": "a4", "extent": [-2.0, -2.0, 2.0, 2.0], "title": "Paper"})).unwrap();
    assert_eq!(r["style"], "classic");
    let l = s.project.layouts.last().unwrap();
    let title = l.elements.iter().find(|e| e.name == "Title").unwrap();
    assert!(matches!(&title.kind, ElementKind::Text { size, .. } if (*size - 18.0).abs() < 1e-9));
}

#[test]
fn slide_colorbar_labels_are_larger_and_fit_without_changing_paper() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let name = "Measured elevation above the local reference datum";
    let raster = Raster::new(
        name,
        2,
        2,
        vec![vec![0.0, 25.0, 75.0, 100.0]],
        GeoTransform { origin_x: -2.0, origin_y: 2.0, pixel_width: 2.0, pixel_height: -2.0 },
        Crs::LonLat,
        None,
        ColorHint::Gray,
        "Float32",
    )
    .unwrap();
    let bytes = geotiff::write(&raster, 0).unwrap();
    let mut s = new_session(Project::default());
    s.map_mut().add_raster(name, rustgis_map::RasterLayer::from_bytes(raster, "elevation.tif", bytes));
    for (profile, expected) in
        [("slide-16x9", 12.0), ("slide-4x3", 12.0), ("a4-portrait", 8.0), ("a0-landscape", 8.0), ("figure-2col", 8.0)]
    {
        for style in rustgis_engine::cmd::layout::PUBLICATION_STYLES.iter().map(|(id, _)| *id) {
            publish_slide(&mut s, profile, json!({"style": style, "legend": "none"}));
            let l = s.project.layouts.last().unwrap();
            let bar = l.elements.iter().find(|e| e.name == "Colorbar").unwrap();
            let ElementKind::Colorbar { text_size, .. } = &bar.kind else { panic!("not a colorbar") };
            assert_eq!(*text_size, expected, "{profile} {style}");
            for dpi in [96.0, 300.0] {
                let loss = rustgis_render::layout::text_loss(l, &s.project.maps, dpi, &Default::default(), bar.id);
                assert!(loss.is_none(), "{profile} {style} at {dpi} dpi: {loss:?}");
            }
        }
    }
}

#[test]
fn a_created_slide_can_be_turned_as_a_custom_page_and_undone() {
    for (id, ratio) in SLIDES {
        let mut s = world();
        publish_slide(&mut s, id, json!({}));
        let l = s.project.layouts.last().unwrap();
        let before = (l.width, l.height);
        s.run("layout.page", &json!({"orientation": "portrait"})).unwrap();
        let l = s.project.layouts.last().unwrap();
        assert_eq!((l.width, l.height), (before.1, before.0));
        s.run("edit.undo", &Value::Null).unwrap();
        dimensions(s.project.layouts.last().unwrap(), ratio);
    }
}

#[test]
fn report_slide_presets_work_for_creation_update_and_undo() {
    for (page, ratio) in [("slide-16x9", 16.0 / 9.0), ("slide-4x3", 4.0 / 3.0), ("SLIDE-16X9", 16.0 / 9.0), ("Slide 4:3", 4.0 / 3.0)] {
        let mut s = world();
        s.run("report.new", &json!({"layer": "Countries", "fields": ["name"], "page": page})).unwrap();
        let report = &s.project.reports[0];
        assert_eq!(report.height, 190.5);
        assert!((report.width / report.height - ratio).abs() < 1e-9, "{page}");
        s.run("report.update", &json!({"page": "a4"})).unwrap();
        s.run("report.update", &json!({"page": page})).unwrap();
        let report = &s.project.reports[0];
        assert_eq!(report.height, 190.5);
        assert!((report.width / report.height - ratio).abs() < 1e-9, "{page}");
        s.run("edit.undo", &Value::Null).unwrap();
        assert_eq!((s.project.reports[0].width, s.project.reports[0].height), (210.0, 297.0));
        let before = s.project.reports.len();
        let err = s.run("report.new", &json!({"layer": "Countries", "page": page, "orientation": "portrait"})).unwrap_err();
        assert!(err.contains("landscape only"), "{err}");
        assert_eq!(s.project.reports.len(), before);
        let err = s.run("report.update", &json!({"page": page, "orientation": "portrait"})).unwrap_err();
        assert!(err.contains("landscape only"), "{err}");
        assert_eq!((s.project.reports[0].width, s.project.reports[0].height), (210.0, 297.0));
    }
}

#[test]
fn report_slide_templates_use_landscape_and_keep_explicit_portrait_errors_atomic() {
    for (page, ratio) in [("slide-16x9", 16.0 / 9.0), ("slide-4x3", 4.0 / 3.0), ("SLIDE-16X9", 16.0 / 9.0), ("Slide 4:3", 4.0 / 3.0)] {
        let mut s = world();
        s.run("report.new", &json!({"layer": "Countries", "fields": ["name"]})).unwrap();
        let sections = s.project.reports[0].sections.len();
        s.run("report.newTemplate", &json!({"page": page, "template": "blank"})).unwrap();
        dimensions(s.project.layouts.last().unwrap(), ratio);
        assert_eq!(s.project.reports[0].sections.len(), sections + 1);
        assert!(s.active_layout.is_none());
        s.run("edit.undo", &Value::Null).unwrap();
        assert!(s.project.layouts.is_empty());
        assert_eq!(s.project.reports[0].sections.len(), sections);
        let err = s.run("report.newTemplate", &json!({"page": page, "orientation": "portrait"})).unwrap_err();
        assert!(err.contains("landscape only"), "{err}");
        assert!(s.project.layouts.is_empty());
        assert_eq!(s.project.reports[0].sections.len(), sections);
    }
}

#[test]
fn report_paper_orientation_defaults_and_custom_dimensions_stay_unchanged() {
    let mut s = world();
    s.run("report.new", &json!({"layer": "Countries", "page": "a4", "width": 320, "height": 200})).unwrap();
    assert_eq!((s.project.reports[0].width, s.project.reports[0].height), (200.0, 320.0));
    s.run("report.update", &json!({"page": "a4"})).unwrap();
    assert_eq!((s.project.reports[0].width, s.project.reports[0].height), (210.0, 297.0));
    for (params, size) in [
        (json!({"template": "blank"}), (215.9, 279.4)),
        (json!({"page": "a4", "template": "blank"}), (210.0, 297.0)),
        (json!({"page": "a4", "orientation": "landscape", "template": "blank"}), (297.0, 210.0)),
    ] {
        s.run("report.newTemplate", &params).unwrap();
        let layout = s.project.layouts.last().unwrap();
        assert_eq!((layout.width, layout.height), size);
    }
}
