//! A legend's `pointSymbols`, `pointScale` and `rowGap` (#3736).

use super::*;

/// A world layout and its legend.
fn laid_out() -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id.into();
    (s, legend)
}

fn saved(s: &Session, legend: u64) -> Value {
    let e = s.project.layouts[0].element(legend as u32).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Legend"]["scaling"].clone()
}

#[test]
fn a_legends_point_symbols_and_row_gap_are_set_in_one_step_and_left_out_at_their_defaults() {
    let (mut s, legend) = laid_out();
    let plain = serde_json::to_string(&s.project.layouts[0]).unwrap();
    assert!(!plain.contains("scaling"));
    let depth = s.undo_depth();
    s.run("layout.update", &json!({"element": legend, "pointSymbols": " Text ", "pointScale": 1.5, "rowGap": 2})).unwrap();
    assert_eq!(saved(&s, legend), json!({"points_with_text": true, "point_scale": 1.5, "row_gap": 2.0}));
    assert_eq!(s.undo_depth(), depth + 1);
    // One given leaves the others; `null` and the default take each off.
    s.run("layout.update", &json!({"element": legend, "pointScale": null})).unwrap();
    assert_eq!(saved(&s, legend), json!({"points_with_text": true, "row_gap": 2.0}));
    for off in [json!({"pointSymbols": null, "rowGap": null}), json!({"pointSymbols": "map", "rowGap": 1})] {
        let mut p = off.clone();
        p["element"] = json!(legend);
        s.run("layout.update", &p).unwrap();
        assert_eq!(serde_json::to_string(&s.project.layouts[0]).unwrap(), plain, "{off}");
        s.run("edit.undo", &Value::Null).unwrap();
    }
    s.run("layout.addElement", &json!({"kind": "legend", "rowGap": 0.5})).unwrap();
    let added = s.project.layouts[0].elements.last().unwrap().id.into();
    assert_eq!(saved(&s, added), json!({"row_gap": 0.5}));
}

#[test]
fn a_scaling_a_legend_cannot_take_is_refused_and_changes_nothing() {
    let (mut s, legend) = laid_out();
    let frame = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap().id;
    s.run("layout.update", &json!({"element": legend, "rowGap": 2})).unwrap();
    s.run("layout.update", &json!({"element": legend, "locked": true})).unwrap();
    let (scale, gap) = (
        "pointScale is a number of times the point symbols' size, 0.5 to 4",
        "rowGap is a number of times the usual row spacing, 0.5 to 3",
    );
    for (command, p, said) in [
        ("layout.update", json!({"element": legend, "pointSymbols": "big", "locked": false}), "pointSymbols is map or text"),
        ("layout.addElement", json!({"kind": "legend", "pointSymbols": true}), "pointSymbols is map or text"),
        ("layout.addElement", json!({"kind": "legend", "pointScale": 0}), scale),
        ("layout.addElement", json!({"kind": "legend", "pointScale": 1e308}), scale),
        ("layout.addElement", json!({"kind": "legend", "rowGap": 0.49}), gap),
        ("layout.update", json!({"element": legend, "rowGap": "2", "locked": false}), gap),
        ("layout.update", json!({"element": frame, "pointSymbols": "text"}), "only legends take pointSymbols"),
        ("layout.update", json!({"element": frame, "pointScale": 2}), "only legends take pointScale"),
        ("layout.addElement", json!({"kind": "scaleBar", "rowGap": 2}), "only legends take rowGap"),
        // `null` is a change, which a locked legend refuses.
        ("layout.update", json!({"element": legend, "pointSymbols": null}), "locked"),
        ("layout.update", json!({"element": legend, "pointScale": null}), "locked"),
        ("layout.update", json!({"element": legend, "rowGap": null}), "locked"),
    ] {
        let before = serde_json::to_value(&s.project).unwrap();
        let err = s.run(command, &p).expect_err(&p.to_string()).to_string();
        assert!(err.contains(said), "{p}: {err}");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{p}");
    }
}

#[test]
fn a_scaling_requires_its_capability_in_a_project_and_in_saved_commands() {
    let (mut s, legend) = laid_out();
    let lists = |v: Value| v["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-legend-scaling")));
    assert!(!lists(serde_json::to_value(&s.project).unwrap()));
    s.run("layout.update", &json!({"element": legend, "pointScale": 2})).unwrap();
    assert!(lists(serde_json::to_value(&s.project).unwrap()));
    let layout = serde_json::to_string(&s.project.layouts[0]).unwrap();
    for (id, params, required) in [
        ("layout.addElement", json!({"kind": "legend", "pointSymbols": "text"}), true),
        ("layout.update", json!({"element": 3, "rowGap": 0.5}), true),
        ("layout.update", json!({"element": 3, "pointSymbols": "map", "pointScale": 1, "rowGap": null}), false),
        ("layout.import", json!({"text": layout}), true),
        ("report.existingTemplate", json!({"text": layout}), true),
        ("script.run", json!({"script": format!("layout.update {}", json!({"element": 3, "rowGap": 2}))}), true),
    ] {
        let mut p = Project::default();
        let task = json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": id, "params": params}]});
        p.tasks.push(serde_json::from_value(task).unwrap());
        assert_eq!(lists(serde_json::to_value(&p).unwrap()), required, "{id} {params}");
    }
}

#[test]
fn a_files_damaged_scaling_is_read_as_usual_and_counted() {
    let (s, legend) = laid_out();
    let read = |scaling: Value| {
        let mut layout = serde_json::to_value(&s.project.layouts[0]).unwrap();
        let e = layout["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == json!(legend)).unwrap();
        e["kind"]["Legend"]["scaling"] = scaling;
        let mut read: rustgis_map::layout::Layout = serde_json::from_value(layout).unwrap();
        let adjusted = read.clamp().elements_adjusted;
        let kind = serde_json::to_value(&read.element(legend as u32).unwrap().kind).unwrap();
        (kind["Legend"]["scaling"].clone(), adjusted)
    };
    for (given, kept, adjusted) in [
        (json!("big"), Value::Null, 1),
        (json!({"point_scale": "2", "row_gap": 2}), json!({"row_gap": 2.0}), 1),
        (json!({"point_scale": 1e300, "row_gap": -1}), json!({"point_scale": 4.0, "row_gap": 0.5}), 1),
        (json!({"points_with_text": 1}), Value::Null, 1),
        (Value::Null, Value::Null, 0),
        (json!({"points_with_text": true}), json!({"points_with_text": true}), 0),
    ] {
        assert_eq!(read(given.clone()), (kept, adjusted), "{given}");
    }
}

/// What a legend no longer holds once its rows are apart is said as the change is made.
#[test]
fn a_wider_row_gap_says_what_the_box_no_longer_holds() {
    let (mut s, legend) = laid_out();
    let mut told = |p: Value| {
        let mark = s.notice_mark();
        s.run("layout.update", &p).unwrap();
        s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("legend")).collect::<Vec<_>>()
    };
    assert_eq!(told(json!({"element": legend, "w": 150, "h": 60, "allClasses": true})), Vec::<String>::new());
    assert!(!told(json!({"element": legend, "rowGap": 3})).is_empty());
}
