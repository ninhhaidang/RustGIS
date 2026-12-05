//! The shape of the patches a legend draws for areas (#3835).

use super::*;

/// A world layout and its legend.
fn laid_out() -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id.into();
    (s, legend)
}

/// The legend's saved shape.
fn saved(s: &Session, legend: u64) -> Value {
    let e = s.project.layouts[0].element(legend as u32).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Legend"]["patch_shape"].clone()
}

#[test]
fn a_legends_patch_shape_is_set_in_one_undo_step_and_left_out_at_its_default() {
    let (mut s, legend) = laid_out();
    assert_eq!(saved(&s, legend), Value::Null);
    let depth = s.undo_depth();
    s.run("layout.update", &json!({"element": legend, "patchShape": " Circle "})).unwrap();
    assert_eq!(saved(&s, legend), json!("circle"));
    assert_eq!(s.undo_depth(), depth + 1);
    s.run("layout.update", &json!({"element": legend, "patchShape": null, "title": "Key"})).unwrap();
    assert_eq!(saved(&s, legend), json!("circle"));
    s.run("layout.update", &json!({"element": legend, "patchShape": "rectangle"})).unwrap();
    assert_eq!(saved(&s, legend), Value::Null);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(saved(&s, legend), json!("circle"));
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(saved(&s, legend), Value::Null);
    s.run("layout.addElement", &json!({"kind": "legend", "patchShape": "rounded"})).unwrap();
    let added = s.project.layouts[0].elements.last().unwrap().id.into();
    assert_eq!(saved(&s, added), json!("rounded"));
}

#[test]
fn a_patch_shape_a_legend_cannot_take_is_refused_and_changes_nothing() {
    let (mut s, legend) = laid_out();
    let frame = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap().id;
    for (command, p, said) in [
        ("layout.update", json!({"element": legend, "patchShape": "star"}), "patchShape is rectangle, rounded or circle"),
        ("layout.update", json!({"element": legend, "patchShape": 2}), "patchShape is rectangle, rounded or circle"),
        ("layout.addElement", json!({"kind": "legend", "patchShape": true}), "patchShape is rectangle, rounded or circle"),
        ("layout.update", json!({"element": frame, "patchShape": "circle"}), "only legends take patchShape"),
        ("layout.addElement", json!({"kind": "scaleBar", "patchShape": "circle"}), "only legends take patchShape"),
    ] {
        let before = serde_json::to_value(&s.project).unwrap();
        let err = s.run(command, &p).expect_err(&p.to_string()).to_string();
        assert!(err.contains(said), "{p}: {err}");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{p}");
    }
}

#[test]
fn a_patch_shape_requires_its_capability_wherever_it_is_saved() {
    let (mut s, legend) = laid_out();
    let lists = |v: Value| v["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-legend-patch-shape")));
    assert!(!lists(serde_json::to_value(&s.project).unwrap()));
    let plain = serde_json::to_string(&s.project.layouts[0]).unwrap();
    s.run("layout.update", &json!({"element": legend, "patchShape": "circle"})).unwrap();
    assert!(lists(serde_json::to_value(&s.project).unwrap()));
    let text = serde_json::to_string(&s.project).unwrap();
    let again: Project = serde_json::from_str(&text).unwrap();
    assert_eq!(serde_json::to_string(&again).unwrap(), text);
    let shaped = serde_json::to_string(&s.project.layouts[0]).unwrap();
    let requires = |id: &str, params: Value| {
        let mut p = Project::default();
        p.tasks.push(
            serde_json::from_value(json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": id, "params": params}]})).unwrap(),
        );
        lists(serde_json::to_value(&p).unwrap())
    };
    for (id, params, required) in [
        ("layout.addElement", json!({"kind": "legend", "patchShape": "rounded"}), true),
        ("layout.update", json!({"element": 3, "patchShape": "Circle"}), true),
        ("layout.update", json!({"element": 3, "patchShape": "rectangle"}), false),
        ("layout.update", json!({"element": 3, "patchShape": null}), false),
        ("layout.update", json!({"element": 3, "patchShape": "star"}), false),
        ("layout.import", json!({"text": shaped}), true),
        ("layout.import", json!({"text": plain}), false),
        ("report.existingTemplate", json!({"text": shaped}), true),
        ("project.openText", json!({"text": text}), true),
        ("script.run", json!({"script": format!("layout.update {}", json!({"element": 3, "patchShape": "circle"}))}), true),
    ] {
        assert_eq!(requires(id, params.clone()), required, "{id} {params}");
    }
}

#[test]
fn a_files_unknown_patch_shape_is_read_as_a_rectangle_and_counted() {
    let (s, legend) = laid_out();
    let read = |shape: Value| {
        let mut layout = serde_json::to_value(&s.project.layouts[0]).unwrap();
        let e = layout["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == json!(legend)).unwrap();
        e["kind"]["Legend"]["patch_shape"] = shape;
        let mut read: rustgis_map::layout::Layout = serde_json::from_value(layout).unwrap();
        let adjusted = read.clamp().elements_adjusted;
        let kind = serde_json::to_value(&read.element(legend as u32).unwrap().kind).unwrap();
        (kind["Legend"]["patch_shape"].clone(), adjusted)
    };
    assert_eq!(read(json!("star")), (Value::Null, 1));
    assert_eq!(read(json!(7)), (Value::Null, 1));
    assert_eq!(read(Value::Null), (Value::Null, 0));
    assert_eq!(read(json!("circle")), (json!("circle"), 0));
}

#[test]
fn a_saved_patch_shape_is_drawn_on_the_page_in_pixels_and_svg() {
    let (mut s, legend) = laid_out();
    let drawn = |s: &mut Session| {
        let layout = s.project.layouts[0].clone();
        let info = crate::render::layout::PageInfo::default();
        let page = crate::render::layout::render(&layout, &mut s.project.maps, 96.0, &info).unwrap();
        let (svg, _) = crate::render::svg::layout_svg(&layout, &mut s.project.maps, 96.0, &info).unwrap();
        (page.data().to_vec(), svg)
    };
    let rectangle = drawn(&mut s);
    s.run("layout.update", &json!({"element": legend, "patchShape": "circle"})).unwrap();
    let circle = drawn(&mut s);
    assert!(rectangle.0 != circle.0, "the page's pixels");
    assert!(rectangle.1 != circle.1, "the page's SVG");
}
