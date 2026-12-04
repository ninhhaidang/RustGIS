//! A legend that draws a layer's sizes nested, on one base (#3347). The sample's cities are drawn
//! with proportional symbols.

use super::*;

/// A world layout and its legend.
fn laid_out() -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id.into();
    (s, legend)
}

/// The legend's saved way of drawing sizes.
fn saved(s: &Session, legend: u64) -> Value {
    let e = s.project.layouts[0].element(legend as u32).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Legend"]["sizes"].clone()
}

#[test]
fn nested_sizes_are_set_in_one_undo_step_and_left_out_as_rows() {
    let (mut s, legend) = laid_out();
    assert_eq!(saved(&s, legend), Value::Null);
    let depth = s.undo_depth();
    s.run("layout.update", &json!({"element": legend, "sizes": "nested"})).unwrap();
    assert_eq!(saved(&s, legend), json!("nested"));
    assert_eq!(s.undo_depth(), depth + 1);
    // `null` leaves it as it is.
    s.run("layout.update", &json!({"element": legend, "sizes": null, "title": "Key"})).unwrap();
    assert_eq!(saved(&s, legend), json!("nested"));
    s.run("layout.update", &json!({"element": legend, "sizes": "rows"})).unwrap();
    assert_eq!(saved(&s, legend), Value::Null);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(saved(&s, legend), json!("nested"));
}

#[test]
fn a_legend_is_added_with_nested_sizes() {
    let (mut s, _) = laid_out();
    s.run("layout.addElement", &json!({"kind": "legend", "sizes": "nested"})).unwrap();
    let added = s.project.layouts[0].elements.last().unwrap().id.into();
    assert_eq!(saved(&s, added), json!("nested"));
}

#[test]
fn sizes_a_legend_cannot_take_are_refused_and_change_nothing() {
    let (mut s, legend) = laid_out();
    let frame = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap().id;
    for (command, p, said) in [
        ("layout.update", json!({"element": legend, "sizes": "big"}), "rows or nested"),
        ("layout.addElement", json!({"kind": "legend", "sizes": 7}), "rows or nested"),
        ("layout.update", json!({"element": frame, "sizes": "nested"}), "only legends take sizes"),
        ("layout.addElement", json!({"kind": "northArrow", "sizes": "nested"}), "only legends take sizes"),
    ] {
        let before = serde_json::to_value(&s.project).unwrap();
        let err = s.run(command, &p).expect_err(&p.to_string()).to_string();
        assert!(err.contains(said), "{p}: {err}");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{p}");
    }
}

#[test]
fn nested_sizes_require_their_capability_wherever_they_are_saved() {
    let (mut s, legend) = laid_out();
    let lists = |v: Value| v["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-legend-nested-sizes")));
    assert!(!lists(serde_json::to_value(&s.project).unwrap()));
    let plain = serde_json::to_string(&s.project.layouts[0]).unwrap();
    s.run("layout.update", &json!({"element": legend, "sizes": "nested"})).unwrap();
    assert!(lists(serde_json::to_value(&s.project).unwrap()));
    let text = serde_json::to_string(&s.project).unwrap();
    let again: Project = serde_json::from_str(&text).unwrap();
    assert_eq!(serde_json::to_string(&again).unwrap(), text);
    let nested = serde_json::to_string(&s.project.layouts[0]).unwrap();
    let requires = |id: &str, params: Value| {
        let mut p = Project::default();
        p.tasks.push(
            serde_json::from_value(json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": id, "params": params}]})).unwrap(),
        );
        lists(serde_json::to_value(&p).unwrap())
    };
    for (id, params, required) in [
        ("layout.addElement", json!({"kind": "legend", "sizes": "nested"}), true),
        ("layout.update", json!({"element": 3, "sizes": "nested"}), true),
        ("layout.update", json!({"element": 3, "sizes": "rows"}), false),
        ("layout.update", json!({"element": 3, "sizes": null}), false),
        ("layout.import", json!({"text": nested}), true),
        ("layout.import", json!({"text": plain}), false),
        ("report.existingTemplate", json!({"text": nested}), true),
        ("script.run", json!({"script": format!("layout.update {}", json!({"element": 3, "sizes": "nested"}))}), true),
    ] {
        assert_eq!(requires(id, params.clone()), required, "{id} {params}");
    }
}

#[test]
fn a_files_unknown_sizes_are_read_as_rows_and_counted() {
    let (s, legend) = laid_out();
    let mut layout = serde_json::to_value(&s.project.layouts[0]).unwrap();
    let elements = layout["elements"].as_array_mut().unwrap();
    let e = elements.iter_mut().find(|e| e["id"] == json!(legend)).unwrap();
    e["kind"]["Legend"]["sizes"] = json!("spiral");
    let mut read: rustgis_map::layout::Layout = serde_json::from_value(layout).unwrap();
    assert_eq!(read.clamp().elements_adjusted, 1);
    let e = read.element(legend as u32).unwrap();
    assert_eq!(serde_json::to_value(&e.kind).unwrap()["Legend"]["sizes"], Value::Null);
}

#[test]
fn nested_sizes_fit_a_box_their_rows_do_not() {
    let (mut s, legend) = laid_out();
    let said = |s: &mut Session, p: Value| {
        s.notices.clear();
        s.run("layout.update", &p).unwrap();
        // The legend's fit: not that its growing box runs past the page's edge (#3389).
        s.notices.iter().any(|n| n.text.to_lowercase().contains("legend") && !n.text.contains("mm past the page's"))
    };
    // Only the cities, whose rows are their name and three sizes.
    let others = ["Countries", "Lakes", "Rivers"];
    s.run("layout.update", &json!({"element": legend, "exclude": others, "w": 90, "textSize": 10})).unwrap();
    let mut h = 10.0;
    while said(&mut s, json!({"element": legend, "h": h, "textSize": 10})) {
        h += 1.0;
        assert!(h < 200.0, "never fits");
    }
    assert!(h > 10.0, "nothing said at any height, so the fit was never checked");
    assert!(!said(&mut s, json!({"element": legend, "sizes": "nested", "h": h - 3.0})), "{h}: the block is shorter than the rows");
}
