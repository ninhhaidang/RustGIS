//! A legend's subtitle, one line under its title (#3324).

use super::*;

/// A world layout and its legend.
fn laid_out() -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id.into();
    (s, legend)
}

/// The legend's saved subtitle.
fn saved(s: &Session, legend: u64) -> Value {
    let e = s.project.layouts[0].element(legend as u32).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Legend"]["subtitle"].clone()
}

#[test]
fn a_subtitle_is_set_in_one_undo_step_and_left_out_when_empty() {
    let (mut s, legend) = laid_out();
    assert_eq!(saved(&s, legend), Value::Null);
    let depth = s.undo_depth();
    s.run("layout.update", &json!({"element": legend, "subtitle": "Thousands, 2024"})).unwrap();
    assert_eq!(saved(&s, legend), json!("Thousands, 2024"));
    assert_eq!(s.undo_depth(), depth + 1);
    // `null` leaves it as it is.
    s.run("layout.update", &json!({"element": legend, "subtitle": null, "title": "Key"})).unwrap();
    assert_eq!(saved(&s, legend), json!("Thousands, 2024"));
    // Spaces alone are kept, as a title's are.
    s.run("layout.update", &json!({"element": legend, "subtitle": "  "})).unwrap();
    assert_eq!(saved(&s, legend), json!("  "));
    s.run("layout.update", &json!({"element": legend, "subtitle": ""})).unwrap();
    assert_eq!(saved(&s, legend), Value::Null);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(saved(&s, legend), json!("  "));
}

#[test]
fn a_legend_is_added_with_a_subtitle() {
    let (mut s, _) = laid_out();
    s.run("layout.addElement", &json!({"kind": "legend", "subtitle": "By region"})).unwrap();
    let added = s.project.layouts[0].elements.last().unwrap().id.into();
    assert_eq!(saved(&s, added), json!("By region"));
}

#[test]
fn a_subtitle_a_legend_cannot_take_is_refused_and_changes_nothing() {
    let (mut s, legend) = laid_out();
    let frame = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap().id;
    let long = "x".repeat(201);
    for (command, p, said) in [
        ("layout.update", json!({"element": legend, "subtitle": 7}), "subtitle"),
        ("layout.addElement", json!({"kind": "legend", "subtitle": ["a"]}), "subtitle"),
        ("layout.update", json!({"element": legend, "subtitle": long.clone()}), "200"),
        ("layout.addElement", json!({"kind": "legend", "subtitle": long}), "200"),
        ("layout.update", json!({"element": frame, "subtitle": "a"}), "only legends take subtitle"),
        ("layout.addElement", json!({"kind": "northArrow", "subtitle": "a"}), "only legends take subtitle"),
    ] {
        let before = serde_json::to_value(&s.project).unwrap();
        let err = s.run(command, &p).expect_err(&p.to_string()).to_string();
        assert!(err.contains(said), "{p}: {err}");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{p}");
    }
    let exact = "é".repeat(200);
    s.run("layout.update", &json!({"element": legend, "subtitle": exact.clone()})).unwrap();
    assert_eq!(saved(&s, legend), json!(exact));
}

#[test]
fn a_subtitle_requires_its_capability_wherever_it_is_saved() {
    let (mut s, legend) = laid_out();
    let lists = |v: Value| v["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-legend-subtitle")));
    assert!(!lists(serde_json::to_value(&s.project).unwrap()));
    let plain = serde_json::to_string(&s.project.layouts[0]).unwrap();
    s.run("layout.update", &json!({"element": legend, "subtitle": "2024"})).unwrap();
    assert!(lists(serde_json::to_value(&s.project).unwrap()));
    let text = serde_json::to_string(&s.project).unwrap();
    let again: Project = serde_json::from_str(&text).unwrap();
    assert_eq!(serde_json::to_string(&again).unwrap(), text);
    let titled = serde_json::to_string(&s.project.layouts[0]).unwrap();
    let requires = |id: &str, params: Value| {
        let mut p = Project::default();
        p.tasks.push(
            serde_json::from_value(json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": id, "params": params}]})).unwrap(),
        );
        lists(serde_json::to_value(&p).unwrap())
    };
    for (id, params, required) in [
        ("layout.addElement", json!({"kind": "legend", "subtitle": "a"}), true),
        ("layout.update", json!({"element": 3, "subtitle": "a"}), true),
        ("layout.update", json!({"element": 3, "subtitle": ""}), false),
        ("layout.update", json!({"element": 3, "subtitle": null}), false),
        // A publication's subtitle is its sheet's, not a legend's.
        ("layout.publication", json!({"title": "t", "subtitle": "a"}), false),
        ("layout.import", json!({"text": titled}), true),
        ("layout.import", json!({"text": plain}), false),
        ("report.existingTemplate", json!({"text": titled}), true),
        ("script.run", json!({"script": format!("layout.update {}", json!({"element": 3, "subtitle": "a"}))}), true),
    ] {
        assert_eq!(requires(id, params.clone()), required, "{id} {params}");
    }
}

#[test]
fn a_files_subtitle_past_the_limit_is_cut_and_counted() {
    let (s, legend) = laid_out();
    let mut layout = serde_json::to_value(&s.project.layouts[0]).unwrap();
    let elements = layout["elements"].as_array_mut().unwrap();
    let e = elements.iter_mut().find(|e| e["id"] == json!(legend)).unwrap();
    e["kind"]["Legend"]["subtitle"] = json!("x".repeat(100_000));
    let mut read: rustgis_map::layout::Layout = serde_json::from_value(layout).unwrap();
    assert_eq!(read.clamp().elements_adjusted, 1);
    let e = read.element(legend as u32).unwrap();
    let kept = serde_json::to_value(&e.kind).unwrap()["Legend"]["subtitle"].as_str().unwrap().chars().count();
    assert_eq!(kept, rustgis_map::layout::MAX_LEGEND_SUBTITLE_CHARS);
}

#[test]
fn a_subtitle_takes_the_rows_room_and_the_fit_says_so() {
    let (mut s, legend) = laid_out();
    // A box its title and rows fill: found by growing it until nothing is said.
    let said = |s: &mut Session, p: Value| {
        s.notices.clear();
        s.run("layout.update", &p).unwrap();
        // The legend's fit: not that its growing box runs past the page's edge (#3389).
        s.notices.iter().any(|n| n.text.to_lowercase().contains("legend") && !n.text.contains("mm past the page's"))
    };
    let mut h = 10.0;
    while said(&mut s, json!({"element": legend, "w": 90, "h": h, "textSize": 10})) {
        h += 1.0;
        assert!(h < 200.0, "never fits");
    }
    assert!(said(&mut s, json!({"element": legend, "subtitle": "2024"})), "{h}: the line takes a row's room");
    let row = crate::render::layout::legend_head_mm("", "2024", 10.0);
    assert!(!said(&mut s, json!({"element": legend, "h": h + row})), "{h}: and no more than that");
}

#[test]
fn a_subtitle_is_exported_as_text_and_said_when_off_the_page() {
    let (mut s, legend) = laid_out();
    s.run("layout.update", &json!({"element": legend, "subtitle": "Surveyed in 2024"})).unwrap();
    let out = std::env::temp_dir().join(format!("rustgis-legend-subtitle-{}.svg", std::process::id()));
    s.run("layout.export", &json!({"path": out.display().to_string()})).unwrap();
    let svg = std::fs::read_to_string(&out).unwrap();
    assert!(svg.contains("Surveyed in 2024"), "no text of it in the SVG");
    // Its title stays on the page; only the subtitle's end runs past it.
    let width = s.project.layouts[0].width;
    let at_edge = json!({"element": legend, "title": "K", "x": width - 12.0, "w": 12.0, "subtitle": ""});
    for (p, cut) in [(at_edge, false), (json!({"element": legend, "subtitle": "W".repeat(60)}), true)] {
        s.run("layout.update", &p).unwrap();
        let mark = s.notice_mark();
        s.run("layout.export", &json!({"path": out.display().to_string()})).unwrap();
        let said = s.notices_since(mark).iter().any(|n| n.text.contains("Text is cut off") && n.text.contains("Legend"));
        assert_eq!(said, cut, "{p}: {:?}", s.notices_since(mark));
    }
    let _ = std::fs::remove_file(&out);
}
