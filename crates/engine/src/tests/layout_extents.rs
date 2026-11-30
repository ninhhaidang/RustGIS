//! A map frame that outlines several other frames: one extent indicator each (#3394).

use super::*;
use rustgis_map::layout::ElementKind;

const BLUE: &str = "#1F4E9A";

/// A world layout with an overview frame and `n` more frames for it to outline.
fn laid_out(n: usize) -> (Session, u64, Vec<u64>) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let mut frame = || {
        s.run("layout.addFrame", &json!({"shape": "rectangle", "x": 10, "y": 10, "w": 40, "h": 30})).unwrap()["element"].as_u64().unwrap()
    };
    let overview = frame();
    let others = (0..n).map(|_| frame()).collect();
    (s, overview, others)
}

fn add(s: &mut Session, frame: u64, of: u64) {
    s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": frame, "of": of})).unwrap();
}

fn update(s: &mut Session, frame: u64, indicator: Value) -> Result<Value, String> {
    s.run("layout.update", &json!({"element": frame, "extentIndicator": indicator})).map_err(|e| e.to_string())
}

/// The frames `frame` outlines, in order, as (frame, colour, width in points).
fn outlined(s: &Session, frame: u64) -> Vec<(u64, String, f64)> {
    let kind = &s.project.layouts[0].element(frame as u32).unwrap().kind;
    assert!(matches!(kind, ElementKind::MapFrame { .. }));
    kind.extent_indicators().iter().map(|i| (i.of.into(), i.color.hex(), i.width)).collect()
}

/// The frames `frame` outlines, in order.
fn frames(s: &Session, frame: u64) -> Vec<u64> {
    outlined(s, frame).into_iter().map(|i| i.0).collect()
}

#[test]
fn a_second_indicator_is_added_beside_the_first() {
    let (mut s, overview, of) = laid_out(2);
    add(&mut s, overview, of[0]);
    s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": overview, "of": of[0], "color": "#1F4E9A", "width": 1}))
        .unwrap();
    let depth = s.undo_depth();
    add(&mut s, overview, of[1]);
    // The new one has the default look; the first keeps its own.
    assert_eq!(outlined(&s, overview), [(of[0], BLUE.into(), 1.0), (of[1], "#D01C1C".into(), 2.0)]);
    assert_eq!(s.undo_depth(), depth + 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(frames(&s, overview), [of[0]]);
}

#[test]
fn a_frame_outlined_already_is_restyled_not_repeated() {
    let (mut s, overview, of) = laid_out(2);
    add(&mut s, overview, of[0]);
    add(&mut s, overview, of[1]);
    s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": overview, "of": of[1], "color": "#1F4E9A"})).unwrap();
    assert_eq!(frames(&s, overview), [of[0], of[1]]);
    assert_eq!(outlined(&s, overview)[1], (of[1], BLUE.into(), 2.0));
}

#[test]
fn a_frame_outlines_at_most_sixteen() {
    let (mut s, overview, of) = laid_out(17);
    for &o in &of[..16] {
        add(&mut s, overview, o);
    }
    let before = serde_json::to_value(&s.project).unwrap();
    let err = s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": overview, "of": of[16]})).unwrap_err().to_string();
    assert!(err.contains("at most 16"), "{err}");
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
    // One outlined already is still restyled.
    s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": overview, "of": of[15], "width": 3})).unwrap();
    assert_eq!(outlined(&s, overview)[15].2, 3.0);
}

#[test]
fn update_restyles_and_removes_the_indicator_it_names() {
    let (mut s, overview, of) = laid_out(3);
    for &o in &of {
        add(&mut s, overview, o);
    }
    update(&mut s, overview, json!({"of": of[1], "width": 3})).unwrap();
    assert_eq!(outlined(&s, overview).iter().map(|i| i.2).collect::<Vec<_>>(), [2.0, 3.0, 2.0]);
    update(&mut s, overview, json!({"of": of[0], "remove": true})).unwrap();
    assert_eq!(frames(&s, overview), [of[1], of[2]]);
    assert_eq!(outlined(&s, overview)[0].2, 3.0);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(frames(&s, overview), of);
    update(&mut s, overview, json!(false)).unwrap();
    assert!(frames(&s, overview).is_empty());
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(frames(&s, overview), of);
}

#[test]
fn update_without_of_changes_a_frames_only_indicator() {
    let (mut s, overview, of) = laid_out(1);
    add(&mut s, overview, of[0]);
    update(&mut s, overview, json!({"color": "#1F4E9A"})).unwrap();
    assert_eq!(outlined(&s, overview), [(of[0], BLUE.into(), 2.0)]);
    update(&mut s, overview, json!({"remove": true})).unwrap();
    assert!(frames(&s, overview).is_empty());
}

#[test]
fn update_refuses_what_it_cannot_tell_and_changes_nothing() {
    let (mut s, overview, of) = laid_out(3);
    add(&mut s, overview, of[0]);
    add(&mut s, overview, of[1]);
    for (indicator, said) in [
        (json!({"color": "#1F4E9A"}), "say which with of"),
        (json!({"remove": true}), "say which with of"),
        (json!({"of": of[2], "width": 3}), "doesn't outline"),
        (json!({"of": of[2], "remove": true}), "doesn't outline"),
        (json!({"of": "first", "width": 3}), "of is the id"),
        (json!({"of": of[0], "remove": "yes"}), "remove is true or false"),
        (json!({"of": of[0], "remove": true, "width": "wide"}), "width must be a number"),
        (json!({"of": of[0], "remove": true, "color": 123}), "color must be"),
    ] {
        let before = serde_json::to_value(&s.project).unwrap();
        let err = update(&mut s, overview, indicator.clone()).expect_err(&indicator.to_string());
        assert!(err.contains(said), "{indicator}: {err}");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{indicator}");
    }
}

#[test]
fn removing_an_outlined_frame_keeps_the_other_indicators() {
    let (mut s, overview, of) = laid_out(3);
    for &o in &of {
        add(&mut s, overview, o);
    }
    update(&mut s, overview, json!({"of": of[1], "color": "#1F4E9A"})).unwrap();
    s.run("layout.removeElement", &json!({"element": of[0]})).unwrap();
    assert_eq!(frames(&s, overview), [of[1], of[2]]);
    assert_eq!(outlined(&s, overview)[0].1, BLUE);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(frames(&s, overview), of);
}

#[test]
fn one_indicator_is_saved_as_before() {
    let (mut s, overview, of) = laid_out(2);
    add(&mut s, overview, of[0]);
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(!saved.to_string().contains("more_extents"));
    assert!(saved["requires"].as_array().is_none_or(|r| !r.contains(&json!("layout-extent-indicators"))));
}

#[test]
fn several_indicators_survive_a_save_and_require_their_capability() {
    let (mut s, overview, of) = laid_out(2);
    add(&mut s, overview, of[0]);
    add(&mut s, overview, of[1]);
    let text = serde_json::to_string(&s.project).unwrap();
    let saved: Value = serde_json::from_str(&text).unwrap();
    assert!(saved["requires"].as_array().unwrap().contains(&json!("layout-extent-indicators")));
    let again: Project = serde_json::from_str(&text).unwrap();
    assert_eq!(serde_json::to_string(&again).unwrap(), text);
    let layout = serde_json::to_string(&s.project.layouts[0]).unwrap();
    let requires = |id: &str, params: Value| {
        let mut p = Project::default();
        p.tasks.push(
            serde_json::from_value(json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": id, "params": params}]})).unwrap(),
        );
        serde_json::to_value(&p).unwrap()["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-extent-indicators")))
    };
    // A saved command can't tell whether the frame outlines another already, so any added needs it.
    assert!(requires("layout.addElement", json!({"kind": "extentIndicator", "of": 2})));
    assert!(requires("layout.update", json!({"element": 1, "extentIndicator": {"of": 2, "width": 1}})));
    assert!(requires("layout.update", json!({"element": 1, "extentIndicator": {"remove": true}})));
    assert!(requires("layout.import", json!({"text": layout})));
    assert!(!requires("layout.update", json!({"element": 1, "extentIndicator": {"width": 1}})));
    assert!(!requires("layout.update", json!({"element": 1, "extentIndicator": false})));
    assert!(!requires("layout.update", json!({"element": 1, "extentIndicator": {"remove": false, "width": 1}})));
    assert!(!requires("layout.addElement", json!({"kind": "northArrow"})));
}

#[test]
fn each_indicator_is_drawn_in_its_own_colour() {
    let (mut s, overview, of) = laid_out(2);
    // The overview shows far more ground than the two it outlines, which sit apart.
    s.run("layout.update", &json!({"element": overview, "scale": 400_000_000, "center": [0, 0]})).unwrap();
    for (frame, lon) in of.iter().zip([-30, 30]) {
        s.run("layout.update", &json!({"element": frame, "scale": 100_000_000, "center": [lon, 0]})).unwrap();
    }
    for (frame, color) in of.iter().zip(["#FF00FF", "#00FFFF"]) {
        s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": overview, "of": frame, "color": color, "width": 4}))
            .unwrap();
    }
    // The overview alone is drawn, so no other element's pixels are counted.
    let mut page = s.project.layouts[0].clone();
    page.elements.iter_mut().for_each(|e| e.visible = u64::from(e.id) == overview);
    let info = crate::render::layout::PageInfo { page: 1, pages: 1, page_name: String::new() };
    let pm = crate::render::layout::render(&page, &mut s.project.maps, 96.0, &info).unwrap();
    for rgb in [[255, 0, 255], [0, 255, 255]] {
        assert!(pm.pixels().iter().any(|p| [p.red(), p.green(), p.blue()] == rgb), "{rgb:?}");
    }
}

#[test]
fn a_files_orphan_and_repeated_indicators_are_dropped() {
    let (mut s, overview, of) = laid_out(2);
    add(&mut s, overview, of[0]);
    let mut layout = serde_json::to_value(&s.project.layouts[0]).unwrap();
    let frame = layout["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == overview).unwrap();
    let kind = &mut frame["kind"]["MapFrame"];
    // The first points nowhere; the rest hold itself, a missing frame, the same frame twice and a
    // width past the limit.
    kind["extent_of"] = json!(999);
    kind["more_extents"] = json!([{"of": overview}, {"of": 998}, {"of": of[1], "width": 99}, {"of": of[1]}, {"of": of[0]}]);
    let mut other = Session::new(Project::default());
    let mark = other.notice_mark();
    other.run("layout.import", &json!({"text": layout.to_string()})).unwrap();
    let said = other.notices_since(mark);
    assert!(said.iter().any(|n| n.text.contains("a repeated extent indicator")), "{said:?}");
    assert_eq!(frames(&other, overview), [of[1], of[0]]);
    assert_eq!(outlined(&other, overview)[0].2, rustgis_map::layout::MAX_INDICATOR_WIDTH);
}

#[test]
fn a_files_indicators_past_the_limit_are_cut_and_said() {
    let (s, overview, of) = laid_out(17);
    let mut layout = serde_json::to_value(&s.project.layouts[0]).unwrap();
    let frame = layout["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == overview).unwrap();
    let kind = &mut frame["kind"]["MapFrame"];
    kind["extent_of"] = json!(of[0]);
    kind["more_extents"] = of[1..].iter().map(|of| json!({"of": of})).collect();
    // How many "cut" and "repaired" notices an import gives, and the frames it keeps.
    let import = |layout: &Value| {
        let mut other = Session::new(Project::default());
        let mark = other.notice_mark();
        other.run("layout.import", &json!({"text": layout.to_string()})).unwrap();
        let said = other.notices_since(mark);
        let count = |part: &str| said.iter().filter(|n| n.text.contains(part)).count();
        (count("extent indicators, legend exclusions"), count("a repeated extent indicator"), frames(&other, overview))
    };
    // A cut element counts as repaired too, as one with a cut name or legend label does.
    assert_eq!(import(&layout), (1, 1, of[..16].to_vec()));
    let frame = layout["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == overview).unwrap();
    frame["kind"]["MapFrame"]["more_extents"].as_array_mut().unwrap().pop();
    assert_eq!(import(&layout), (0, 0, of[..16].to_vec()), "16 are within the limit and say nothing");
}

#[test]
fn a_files_further_width_past_the_limit_is_said() {
    let (mut s, overview, of) = laid_out(2);
    add(&mut s, overview, of[0]);
    add(&mut s, overview, of[1]);
    let mut layout = serde_json::to_value(&s.project.layouts[0]).unwrap();
    let said = |layout: &Value| {
        let mut other = Session::new(Project::default());
        let mark = other.notice_mark();
        other.run("layout.import", &json!({"text": layout.to_string()})).unwrap();
        let repaired = other.notices_since(mark).iter().filter(|n| n.text.contains("value out of range")).count();
        (repaired, outlined(&other, overview)[1].2)
    };
    assert_eq!(said(&layout), (0, 2.0), "a file within its limits says nothing");
    let frame = layout["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == overview).unwrap();
    frame["kind"]["MapFrame"]["more_extents"][0]["width"] = json!(99);
    assert_eq!(said(&layout), (1, rustgis_map::layout::MAX_INDICATOR_WIDTH));
}

fn number(s: &mut Session, frame: u64, value: Value) -> Result<Value, String> {
    s.run("layout.update", &json!({"element": frame, "extentNumbers": value})).map_err(|e| e.to_string())
}

/// What `frame` is saved with under `extent_numbers`.
fn saved_numbers(s: &Session, frame: u64) -> Value {
    serde_json::to_value(&s.project.layouts[0].element(frame as u32).unwrap().kind).unwrap()["MapFrame"]["extent_numbers"].clone()
}

fn requires_numbers(project: &Project) -> bool {
    serde_json::to_value(project).unwrap()["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-extent-numbers")))
}

#[test]
fn numbering_is_turned_on_and_off_and_undone() {
    let (mut s, overview, of) = laid_out(2);
    add(&mut s, overview, of[0]);
    let depth = s.undo_depth();
    number(&mut s, overview, json!(true)).unwrap();
    assert_eq!(saved_numbers(&s, overview), true);
    assert_eq!(s.undo_depth(), depth + 1);
    // Left out as not set: it stays as it is.
    number(&mut s, overview, Value::Null).unwrap();
    assert_eq!(saved_numbers(&s, overview), true);
    number(&mut s, overview, json!(false)).unwrap();
    assert_eq!(saved_numbers(&s, overview), Value::Null, "off is left out of the file");
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(saved_numbers(&s, overview), true);
}

#[test]
fn numbering_refuses_what_is_not_a_map_frame_or_a_switch() {
    let (mut s, overview, of) = laid_out(1);
    add(&mut s, overview, of[0]);
    let legend = s.run("layout.addElement", &json!({"kind": "legend"})).unwrap()["element"].as_u64().unwrap();
    for (element, value, said) in [
        (legend, json!(true), "only map frames number their extent indicators"),
        (overview, json!("yes"), "extentNumbers is true or false"),
        (overview, json!(1), "extentNumbers is true or false"),
    ] {
        let before = serde_json::to_value(&s.project).unwrap();
        let err = number(&mut s, element, value.clone()).expect_err(&value.to_string());
        assert!(err.contains(said), "{value}: {err}");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{value}");
    }
}

#[test]
fn numbering_is_saved_with_its_capability_and_left_out_otherwise() {
    let (mut s, overview, of) = laid_out(1);
    add(&mut s, overview, of[0]);
    assert!(!serde_json::to_string(&s.project).unwrap().contains("extent_numbers"));
    assert!(!requires_numbers(&s.project));
    number(&mut s, overview, json!(true)).unwrap();
    assert!(requires_numbers(&s.project));
    let text = serde_json::to_string(&s.project).unwrap();
    let again: Project = serde_json::from_str(&text).unwrap();
    assert_eq!(serde_json::to_string(&again).unwrap(), text);
    // With its indicators removed the frame keeps the setting, for the next one added.
    update(&mut s, overview, json!(false)).unwrap();
    assert_eq!(saved_numbers(&s, overview), true);
    assert!(requires_numbers(&s.project));
}

#[test]
fn saved_commands_that_number_require_the_capability() {
    let (mut s, overview, of) = laid_out(1);
    add(&mut s, overview, of[0]);
    number(&mut s, overview, json!(true)).unwrap();
    let layout = serde_json::to_string(&s.project.layouts[0]).unwrap();
    let requires = |id: &str, params: Value| {
        let mut p = Project::default();
        p.tasks.push(
            serde_json::from_value(json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": id, "params": params}]})).unwrap(),
        );
        requires_numbers(&p)
    };
    assert!(requires("layout.update", json!({"element": 1, "extentNumbers": true})));
    assert!(requires("layout.import", json!({"text": layout})));
    assert!(requires("script.run", json!({"script": "layout.update {\"element\": 1, \"extentNumbers\": true}"})));
    assert!(!requires("layout.update", json!({"element": 1, "extentNumbers": false})));
    assert!(!requires("layout.update", json!({"element": 1, "extentNumbers": null})));
    assert!(!requires("layout.addElement", json!({"kind": "northArrow"})));
}
