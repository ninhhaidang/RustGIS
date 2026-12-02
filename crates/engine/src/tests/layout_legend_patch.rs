//! The size of the patches a legend draws for lines and polygons (#3559).

use super::*;

/// A world layout and its legend.
fn laid_out() -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id.into();
    (s, legend)
}

/// The legend's saved settings.
fn saved(s: &Session, legend: u64) -> Value {
    let e = s.project.layouts[0].element(legend as u32).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Legend"].clone()
}

#[test]
fn a_legends_patch_is_set_in_one_undo_step_and_left_out_at_its_default() {
    let (mut s, legend) = laid_out();
    assert_eq!((saved(&s, legend)["patch_width"].clone(), saved(&s, legend)["patch_height"].clone()), (Value::Null, Value::Null));
    let depth = s.undo_depth();
    s.run("layout.update", &json!({"element": legend, "patchWidth": 30, "patchHeight": 12.5})).unwrap();
    assert_eq!((saved(&s, legend)["patch_width"].clone(), saved(&s, legend)["patch_height"].clone()), (json!(30.0), json!(12.5)));
    assert_eq!(s.undo_depth(), depth + 1);
    // `null` leaves each as it is, and one given leaves the other.
    s.run("layout.update", &json!({"element": legend, "patchWidth": null, "patchHeight": null, "title": "Key"})).unwrap();
    assert_eq!((saved(&s, legend)["patch_width"].clone(), saved(&s, legend)["patch_height"].clone()), (json!(30.0), json!(12.5)));
    s.run("layout.update", &json!({"element": legend, "patchHeight": 9})).unwrap();
    assert_eq!((saved(&s, legend)["patch_width"].clone(), saved(&s, legend)["patch_height"].clone()), (json!(30.0), Value::Null));
    // The defaults are left out, so layouts saved before keep their bytes.
    s.run("layout.update", &json!({"element": legend, "patchWidth": 16})).unwrap();
    assert_eq!((saved(&s, legend)["patch_width"].clone(), saved(&s, legend)["patch_height"].clone()), (Value::Null, Value::Null));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(saved(&s, legend)["patch_width"], json!(30.0));
}

#[test]
fn a_legend_is_added_with_a_patch_and_the_limits_are_kept() {
    let (mut s, _) = laid_out();
    s.run("layout.addElement", &json!({"kind": "legend", "patchWidth": 40, "patchHeight": 20})).unwrap();
    let added = s.project.layouts[0].elements.last().unwrap().id.into();
    assert_eq!((saved(&s, added)["patch_width"].clone(), saved(&s, added)["patch_height"].clone()), (json!(40.0), json!(20.0)));
    for (width, height) in [(4.0, 3.0), (100.0, 100.0)] {
        s.run("layout.update", &json!({"element": added, "patchWidth": width, "patchHeight": height})).unwrap();
        assert_eq!((saved(&s, added)["patch_width"].clone(), saved(&s, added)["patch_height"].clone()), (json!(width), json!(height)));
    }
}

#[test]
fn a_patch_a_legend_cannot_take_is_refused_and_changes_nothing() {
    let (mut s, legend) = laid_out();
    let frame = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap().id;
    for (command, p, said) in [
        ("layout.update", json!({"element": legend, "patchWidth": 3.9}), "patchWidth"),
        ("layout.update", json!({"element": legend, "patchWidth": 100.1}), "4 to 100"),
        ("layout.update", json!({"element": legend, "patchHeight": 2.9}), "patchHeight"),
        ("layout.update", json!({"element": legend, "patchHeight": 101}), "3 to 100"),
        ("layout.update", json!({"element": legend, "patchWidth": "wide"}), "patchWidth"),
        ("layout.update", json!({"element": legend, "patchHeight": true}), "patchHeight"),
        ("layout.addElement", json!({"kind": "legend", "patchWidth": -1}), "patchWidth"),
        ("layout.addElement", json!({"kind": "legend", "patchHeight": [9]}), "patchHeight"),
        ("layout.update", json!({"element": frame, "patchWidth": 20}), "only legends take patchWidth"),
        ("layout.addElement", json!({"kind": "scaleBar", "patchHeight": 9}), "only legends take patchHeight"),
    ] {
        let before = serde_json::to_value(&s.project).unwrap();
        let err = s.run(command, &p).expect_err(&p.to_string()).to_string();
        assert!(err.contains(said), "{p}: {err}");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{p}");
    }
}

#[test]
fn a_patch_requires_its_capability_wherever_it_is_saved() {
    let (mut s, legend) = laid_out();
    let lists = |v: Value| v["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-legend-patch-size")));
    assert!(!lists(serde_json::to_value(&s.project).unwrap()));
    let plain = serde_json::to_string(&s.project.layouts[0]).unwrap();
    s.run("layout.update", &json!({"element": legend, "patchHeight": 20})).unwrap();
    assert!(lists(serde_json::to_value(&s.project).unwrap()));
    let text = serde_json::to_string(&s.project).unwrap();
    let again: Project = serde_json::from_str(&text).unwrap();
    assert_eq!(serde_json::to_string(&again).unwrap(), text);
    let sized = serde_json::to_string(&s.project.layouts[0]).unwrap();
    let requires = |id: &str, params: Value| {
        let mut p = Project::default();
        p.tasks.push(
            serde_json::from_value(json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": id, "params": params}]})).unwrap(),
        );
        lists(serde_json::to_value(&p).unwrap())
    };
    for (id, params, required) in [
        ("layout.addElement", json!({"kind": "legend", "patchWidth": 20}), true),
        ("layout.update", json!({"element": 3, "patchHeight": 20}), true),
        ("layout.update", json!({"element": 3, "patchWidth": 16, "patchHeight": 9}), false),
        ("layout.update", json!({"element": 3, "patchWidth": null}), false),
        ("layout.update", json!({"element": 3, "patchWidth": "wide"}), false),
        ("layout.import", json!({"text": sized}), true),
        ("layout.import", json!({"text": plain}), false),
        ("report.existingTemplate", json!({"text": sized}), true),
        ("script.run", json!({"script": format!("layout.update {}", json!({"element": 3, "patchWidth": 20}))}), true),
    ] {
        assert_eq!(requires(id, params.clone()), required, "{id} {params}");
    }
}

#[test]
fn a_files_patch_out_of_range_is_brought_in_and_counted() {
    let (s, legend) = laid_out();
    let read = |width: Value, height: Value| {
        let mut layout = serde_json::to_value(&s.project.layouts[0]).unwrap();
        let e = layout["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == json!(legend)).unwrap();
        e["kind"]["Legend"]["patch_width"] = width;
        e["kind"]["Legend"]["patch_height"] = height;
        let mut read: rustgis_map::layout::Layout = serde_json::from_value(layout).unwrap();
        let adjusted = read.clamp().elements_adjusted;
        let kind = serde_json::to_value(&read.element(legend as u32).unwrap().kind).unwrap();
        (kind["Legend"]["patch_width"].clone(), kind["Legend"]["patch_height"].clone(), adjusted)
    };
    assert_eq!(read(json!(1000.0), json!(0.5)), (json!(100.0), json!(3.0), 1));
    assert_eq!(read(json!(0.0), json!(1e9)), (json!(4.0), json!(100.0), 1));
    // Below the least goes to the least.
    assert_eq!(read(json!(-5.0), json!(30.0)), (json!(4.0), json!(30.0), 1));
    assert_eq!(read(json!(20.0), json!(12.0)), (json!(20.0), json!(12.0), 0));
}

#[test]
fn a_patch_takes_the_legends_room_and_the_fit_says_so() {
    let (mut s, legend) = laid_out();
    // A box its title and rows fill: found by growing it until nothing is said.
    let said = |s: &mut Session, p: Value, notice: &[&str]| {
        s.notices.clear();
        s.run("layout.update", &p).unwrap();
        s.notices.iter().any(|n| n.text.starts_with("the legend") && notice.iter().any(|k| n.text.contains(k)))
    };
    // What the fit says of a legend that is too tall for its box, and of one too wide.
    let (tall_notice, wide_notice) = (["lists more than fits its box"], ["columns are wider than its box", "lists more than fits its box"]);
    let mut h = 10.0;
    while said(&mut s, json!({"element": legend, "w": 90, "h": h, "textSize": 10, "patchWidth": 16, "patchHeight": 9}), &tall_notice) {
        h += 1.0;
        assert!(h < 300.0, "never fits");
    }
    assert!(said(&mut s, json!({"element": legend, "patchHeight": 40}), &tall_notice), "{h}: taller patches take taller rows");
    assert!(!said(&mut s, json!({"element": legend, "patchHeight": 3}), &tall_notice), "{h}: smaller patches never need more room");
    // As wide as its box: a wider patch pushes the text out of it.
    let mut w = 20.0;
    while said(&mut s, json!({"element": legend, "w": w, "h": 200, "patchHeight": 9}), &wide_notice) {
        w += 1.0;
        assert!(w < 300.0, "never fits");
    }
    assert!(said(&mut s, json!({"element": legend, "patchWidth": 60}), &wide_notice), "{w}: wider patches take a wider legend");
}
