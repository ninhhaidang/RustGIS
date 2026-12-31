//! The width a legend's names and class labels are broken to (#3854).

use super::layout_notices::legend_said;
use super::*;

/// A world layout and its legend.
fn laid_out() -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id.into();
    (s, legend)
}

/// The legend's saved width.
fn saved(s: &Session, legend: u64) -> Value {
    let e = s.project.layouts[0].element(legend as u32).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Legend"]["wrap_width"].clone()
}

#[test]
fn a_legends_wrap_width_is_set_in_one_undo_step_and_0_turns_it_off() {
    let (mut s, legend) = laid_out();
    assert_eq!(saved(&s, legend), Value::Null);
    let depth = s.undo_depth();
    s.run("layout.update", &json!({"element": legend, "wrapWidth": 35})).unwrap();
    assert_eq!(saved(&s, legend), json!(35.0));
    assert_eq!(s.undo_depth(), depth + 1);
    s.run("layout.update", &json!({"element": legend, "wrapWidth": null, "title": "Key"})).unwrap();
    assert_eq!(saved(&s, legend), json!(35.0));
    s.run("layout.update", &json!({"element": legend, "wrapWidth": 0})).unwrap();
    assert_eq!(saved(&s, legend), Value::Null);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(saved(&s, legend), json!(35.0));
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(saved(&s, legend), Value::Null);
    for (given, kept) in [(json!(5), json!(5.0)), (json!(2000), json!(2000.0)), (json!(0), Value::Null)] {
        s.run("layout.addElement", &json!({"kind": "legend", "wrapWidth": given})).unwrap();
        let added = s.project.layouts[0].elements.last().unwrap().id.into();
        assert_eq!(saved(&s, added), kept, "{given}");
    }
}

#[test]
fn a_wrap_width_a_legend_cannot_take_is_refused_and_changes_nothing() {
    let (mut s, legend) = laid_out();
    let frame = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap().id;
    let range = "wrapWidth is a number of mm, 5 to 2000, or 0 for none";
    for (command, p, said) in [
        ("layout.update", json!({"element": legend, "wrapWidth": 4.9}), range),
        ("layout.update", json!({"element": legend, "wrapWidth": 2001}), range),
        ("layout.update", json!({"element": legend, "wrapWidth": -1}), range),
        ("layout.update", json!({"element": legend, "wrapWidth": "30"}), range),
        ("layout.addElement", json!({"kind": "legend", "wrapWidth": true}), range),
        ("layout.update", json!({"element": frame, "wrapWidth": 30}), "only legends take wrapWidth"),
        ("layout.addElement", json!({"kind": "scaleBar", "wrapWidth": 30}), "only legends take wrapWidth"),
    ] {
        let before = serde_json::to_value(&s.project).unwrap();
        let err = s.run(command, &p).expect_err(&p.to_string()).to_string();
        assert!(err.contains(said), "{p}: {err}");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{p}");
    }
}

#[test]
fn a_wrap_width_requires_its_capability_wherever_it_is_saved() {
    let (mut s, legend) = laid_out();
    let lists = |v: Value| v["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-legend-wrap")));
    assert!(!lists(serde_json::to_value(&s.project).unwrap()));
    let plain = serde_json::to_string(&s.project.layouts[0]).unwrap();
    s.run("layout.update", &json!({"element": legend, "wrapWidth": 30})).unwrap();
    assert!(lists(serde_json::to_value(&s.project).unwrap()));
    let text = serde_json::to_string(&s.project).unwrap();
    let again: Project = serde_json::from_str(&text).unwrap();
    assert_eq!(serde_json::to_string(&again).unwrap(), text);
    let wrapped = serde_json::to_string(&s.project.layouts[0]).unwrap();
    let requires = |id: &str, params: Value| {
        let mut p = Project::default();
        p.tasks.push(
            serde_json::from_value(json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": id, "params": params}]})).unwrap(),
        );
        lists(serde_json::to_value(&p).unwrap())
    };
    for (id, params, required) in [
        ("layout.addElement", json!({"kind": "legend", "wrapWidth": 30}), true),
        ("layout.update", json!({"element": 3, "wrapWidth": 30}), true),
        ("layout.update", json!({"element": 3, "wrapWidth": 0}), false),
        ("layout.update", json!({"element": 3, "wrapWidth": null}), false),
        ("layout.update", json!({"element": 3, "wrapWidth": 1}), false),
        ("layout.import", json!({"text": wrapped}), true),
        ("layout.import", json!({"text": plain}), false),
        ("report.existingTemplate", json!({"text": wrapped}), true),
        ("project.openText", json!({"text": text}), true),
        ("script.run", json!({"script": format!("layout.update {}", json!({"element": 3, "wrapWidth": 30}))}), true),
    ] {
        assert_eq!(requires(id, params.clone()), required, "{id} {params}");
    }
}

#[test]
fn a_files_wrap_width_out_of_range_is_brought_into_it_and_counted() {
    let (s, legend) = laid_out();
    let read = |width: Value| {
        let mut layout = serde_json::to_value(&s.project.layouts[0]).unwrap();
        let e = layout["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == json!(legend)).unwrap();
        e["kind"]["Legend"]["wrap_width"] = width;
        let mut read: rustgis_map::layout::Layout = serde_json::from_value(layout).unwrap();
        let adjusted = read.clamp().elements_adjusted;
        let kind = serde_json::to_value(&read.element(legend as u32).unwrap().kind).unwrap();
        (kind["Legend"]["wrap_width"].clone(), adjusted)
    };
    assert_eq!(read(json!(1)), (json!(5.0), 1));
    assert_eq!(read(json!(1e9)), (json!(2000.0), 1));
    assert_eq!(read(json!(0)), (Value::Null, 1));
    assert_eq!(read(json!(-3)), (Value::Null, 1));
    assert_eq!(read(Value::Null), (Value::Null, 0));
    assert_eq!(read(json!(30)), (json!(30.0), 0));
}

#[test]
fn a_saved_wrap_width_is_drawn_on_the_page_in_pixels_and_svg_and_said_when_rows_drop() {
    let (mut s, legend) = laid_out();
    let long = "Countries of the world as drawn by this sample map";
    s.run("layout.update", &json!({"element": legend, "labels": {"Countries": long}, "w": 60, "h": 120})).unwrap();
    let drawn = |s: &mut Session| {
        let layout = s.project.layouts[0].clone();
        let info = rustgis_render::layout::PageInfo::default();
        let page = rustgis_render::layout::render(&layout, &mut s.project.maps, 96.0, &info).unwrap();
        let (svg, _) = rustgis_render::svg::layout_svg(&layout, &mut s.project.maps, 96.0, &info).unwrap();
        (page.data().to_vec(), svg)
    };
    let one_line = drawn(&mut s);
    s.run("layout.update", &json!({"element": legend, "wrapWidth": 25})).unwrap();
    let wrapped = drawn(&mut s);
    assert!(one_line.0 != wrapped.0, "the page's pixels");
    assert!(one_line.1 != wrapped.1, "the page's SVG");
    // In a box that no longer holds the taller rows, the legend says so.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": legend, "wrapWidth": 5, "h": 14})).unwrap();
    let said = legend_said(&s, mark).join("\n");
    assert!(said.contains("its last rows or the ends of long labels are left out"), "{said}");
}
