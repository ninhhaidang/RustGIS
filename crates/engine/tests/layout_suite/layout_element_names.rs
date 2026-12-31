//! An element's name is its own within its layout, and `"element"` and `"frame"` take it as well
//! as the id (#4352, #4407).

use super::*;

/// A blank layout with one text element per name, and each element's id.
fn layout_with(names: &[&str]) -> (Session, Vec<u64>) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "blank"})).unwrap();
    let ids = names
        .iter()
        .map(|n| {
            let id = s.run("layout.addElement", &json!({"kind": "text", "text": "x"})).unwrap()["element"].as_u64().unwrap();
            s.run("layout.update", &json!({"element": id, "name": n})).unwrap();
            id
        })
        .collect();
    (s, ids)
}

fn names(s: &Session) -> Vec<String> {
    s.project.layouts[s.active_layout.unwrap()].elements.iter().map(|e| e.name.clone()).collect()
}

/// Gives element `id` a name the commands would refuse, as a project saved before has it.
fn force_name(s: &mut Session, id: u64, name: &str) {
    let li = s.active_layout.unwrap();
    s.project.layouts[li].element_mut(u32::try_from(id).unwrap()).unwrap().name = name.into();
}

#[test]
fn a_new_or_duplicated_element_takes_a_name_of_its_own() {
    let mut s = world();
    s.run("layout.new", &json!({"template": "blank"})).unwrap();
    let first = s.run("layout.addElement", &json!({"kind": "text", "text": "a"})).unwrap()["element"].clone();
    s.run("layout.addElement", &json!({"kind": "text", "text": "b"})).unwrap();
    assert_eq!(names(&s), ["Text", "Text 2"]);
    s.run("layout.update", &json!({"element": first, "name": "TEXT 3"})).unwrap();
    s.run("layout.addElement", &json!({"kind": "text", "text": "c"})).unwrap();
    s.run("layout.addElement", &json!({"kind": "text", "text": "d"})).unwrap();
    // "Text" is free again; "text 3" is taken whatever its case.
    assert_eq!(names(&s), ["TEXT 3", "Text 2", "Text", "Text 4"]);
    let copy = s.run("layout.duplicateElement", &json!({"element": "text 3"})).unwrap();
    assert_eq!(copy["name"], "TEXT 3 2");
}

#[test]
fn the_same_name_is_free_in_another_layout() {
    let (mut s, _) = layout_with(&["North"]);
    s.run("layout.new", &json!({"template": "blank"})).unwrap();
    s.run("layout.addElement", &json!({"kind": "text", "text": "x"})).unwrap();
    s.run("layout.update", &json!({"element": "Text", "name": "North"})).unwrap();
    assert_eq!(names(&s), ["North"]);
}

#[test]
fn a_rename_to_a_name_in_use_is_refused_and_changes_nothing() {
    let (mut s, ids) = layout_with(&["A", "B"]);
    let before = serde_json::to_value(&s.project.layouts[0]).unwrap();
    let why = s.run("layout.update", &json!({"element": ids[1], "name": "a", "x": 50})).unwrap_err();
    assert_eq!(why, "another element is named 'a'");
    assert_eq!(serde_json::to_value(&s.project.layouts[0]).unwrap(), before);
    // Its own name in other letters is its own.
    s.run("layout.update", &json!({"element": "A", "name": "a"})).unwrap();
    assert_eq!(names(&s), ["a", "B"]);
}

#[test]
fn a_profiles_rename_is_refused_too() {
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
    let frame = s.project.layouts[0].first_frame().unwrap();
    s.run("layout.update", &json!({"element": frame, "center": [10.02, 45.02], "scale": 1e5})).unwrap();
    s.run("layout.addElement", &json!({"kind": "section", "at": [10.02, 45.02]})).unwrap();
    let id = s.run("layout.addElement", &json!({"kind": "profile"})).unwrap()["element"].clone();
    let why = s.run("layout.update", &json!({"element": id, "name": "title"})).unwrap_err();
    assert_eq!(why, "another element is named 'title'");
}

#[test]
fn element_takes_an_id_or_a_name() {
    let (mut s, ids) = layout_with(&["Vertex_1", "3"]);
    s.run("layout.update", &json!({"element": "vertex_1", "x": 40})).unwrap();
    assert_eq!(s.project.layouts[0].elements[0].x, 40.0);
    // A string is a name, even one that reads as a number.
    s.run("layout.arrange", &json!({"element": "3", "to": "back"})).unwrap();
    assert_eq!(s.project.layouts[0].elements[0].id, u32::try_from(ids[1]).unwrap());
    s.run("layout.removeElement", &json!({"element": "3"})).unwrap();
    assert_eq!(names(&s), ["Vertex_1"]);
    assert_eq!(s.run("layout.removeElement", &json!({"element": "3"})).unwrap_err(), "no element '3'");
    assert_eq!(s.run("layout.removeElement", &json!({"element": true})).unwrap_err(), "element is required");
}

#[test]
fn zoom_frame_takes_a_frames_name() {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    s.run("layout.frameZoom", &json!({"element": "Map Frame", "to": "full"})).unwrap();
    let why = s.run("layout.frameZoom", &json!({"element": "Title", "to": "full"})).unwrap_err();
    assert!(why.ends_with("isn't a map frame"), "{why}");
    // "frame" is the same parameter under its other name.
    let why = s.run("layout.frameZoom", &json!({"frame": "Title", "to": "full"})).unwrap_err();
    assert!(why.ends_with("isn't a map frame"), "{why}");
}

#[test]
fn a_null_element_does_not_hide_a_named_frame() {
    let mut s = world();
    let (first, inset) = two_frames(&mut s);
    let zoomed = |s: &mut Session, p: Value| s.run("layout.frameZoom", &p).unwrap()["element"].as_u64().and_then(|v| u32::try_from(v).ok());
    assert_eq!(zoomed(&mut s, json!({"element": null, "frame": "Inset", "to": "full"})), Some(inset));
    assert_eq!(zoomed(&mut s, json!({"element": null, "to": "full"})), Some(first));
}

/// The map layout's first frame and a second one named "Inset".
fn two_frames(s: &mut Session) -> (u32, u32) {
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let first = s.project.layouts[0].first_frame().unwrap();
    let id = s.run("layout.addFrame", &json!({"x": 120, "y": 160, "w": 40, "h": 30})).unwrap()["element"].clone();
    let inset = id.as_u64().and_then(|v| u32::try_from(v).ok()).unwrap();
    s.run("layout.update", &json!({"element": inset, "name": "Inset"})).unwrap();
    (first, inset)
}

/// The map frame a legend was linked to.
fn legend_frame(s: &Session, id: &Value) -> u32 {
    let l = &s.project.layouts[0];
    let id = id.as_u64().and_then(|v| u32::try_from(v).ok()).unwrap();
    match &l.element(id).unwrap().kind {
        rustgis_map::layout::ElementKind::Legend { frame, .. } => *frame,
        _ => panic!("element {id} isn't a legend"),
    }
}

#[test]
fn a_frame_takes_a_map_frames_name() {
    let mut s = world();
    let (first, inset) = two_frames(&mut s);
    // The name links the legend to that frame, not the first one (#4407).
    let id = s.run("layout.addElement", &json!({"kind": "legend", "frame": "Inset"})).unwrap()["element"].clone();
    assert_eq!(legend_frame(&s, &id), inset);
    // An id still works.
    let id = s.run("layout.addElement", &json!({"kind": "legend", "frame": first})).unwrap()["element"].clone();
    assert_eq!(legend_frame(&s, &id), first);
    // layout.frameZoom takes the name under the same parameter.
    let zoomed = s.run("layout.frameZoom", &json!({"frame": "Inset", "to": "full"})).unwrap();
    assert_eq!(zoomed["element"], json!(inset));
}

#[test]
fn a_series_takes_a_map_frames_name() {
    let mut s = world();
    let (first, inset) = two_frames(&mut s);
    s.run("layout.series", &json!({"layer": "Countries", "nameField": "name", "frame": "Inset"})).unwrap();
    assert_eq!(s.project.layouts[0].series.as_ref().unwrap().frame, inset);
    // An unknown name is refused, and the series keeps its frame.
    let why = s.run("layout.series", &json!({"layer": "Countries", "frame": "Locator"})).unwrap_err();
    assert_eq!(why, "no element 'Locator'");
    assert_eq!(s.project.layouts[0].series.as_ref().unwrap().frame, inset);
    // Without one, the first frame, as before.
    s.run("layout.series", &json!({"layer": "Countries", "nameField": "name"})).unwrap();
    assert_eq!(s.project.layouts[0].series.as_ref().unwrap().frame, first);
}

#[test]
fn a_frame_naming_nothing_is_refused_and_changes_nothing() {
    let mut s = world();
    let _ = two_frames(&mut s);
    let before = serde_json::to_value(&s.project.layouts[0]).unwrap();
    let why = s.run("layout.addElement", &json!({"kind": "legend", "frame": "Locator"})).unwrap_err();
    assert_eq!(why, "no element 'Locator'");
    assert_eq!(serde_json::to_value(&s.project.layouts[0]).unwrap(), before);
    // A name an element has that isn't a map frame is refused too.
    let why = s.run("layout.addElement", &json!({"kind": "legend", "frame": "Title"})).unwrap_err();
    assert!(why.ends_with("isn't a map frame"), "{why}");
    assert_eq!(serde_json::to_value(&s.project.layouts[0]).unwrap(), before);
}

#[test]
fn a_frame_that_is_neither_a_number_nor_text_is_refused() {
    let mut s = world();
    let _ = two_frames(&mut s);
    let before = serde_json::to_value(&s.project.layouts[0]).unwrap();
    for frame in [json!(true), json!({}), json!(-1), json!(1.5)] {
        let why = s.run("layout.addElement", &json!({"kind": "legend", "frame": frame})).unwrap_err();
        assert_eq!(why, "frame must be a map frame's name or id", "{frame}");
        assert_eq!(serde_json::to_value(&s.project.layouts[0]).unwrap(), before, "{frame}");
    }
}

#[test]
fn an_element_for_zoom_frame_that_is_neither_a_number_nor_text_is_refused_by_its_key() {
    let mut s = world();
    let _ = two_frames(&mut s);
    let before = serde_json::to_value(&s.project.layouts[0]).unwrap();
    for element in [json!(true), json!({}), json!(-1), json!(1.5)] {
        let why = s.run("layout.frameZoom", &json!({"element": element})).unwrap_err();
        assert_eq!(why, "element must be a map frame's name or id", "{element}");
        assert_eq!(serde_json::to_value(&s.project.layouts[0]).unwrap(), before, "{element}");
    }
}

#[test]
fn a_repeated_name_of_a_saved_project_is_kept_and_asks_for_the_id() {
    let (mut s, ids) = layout_with(&["A", "B"]);
    force_name(&mut s, ids[1], "A");
    let saved = serde_json::to_value(&s.project.layouts[0]).unwrap();
    let mut loaded: rustgis_map::layout::Layout = serde_json::from_value(saved).unwrap();
    loaded.clamp();
    s.project.layouts[0] = loaded;
    assert_eq!(names(&s), ["A", "A"]);
    let why = s.run("layout.removeElement", &json!({"element": "A"})).unwrap_err();
    assert_eq!(why, format!("2 elements are named 'A': give the id ({}, {})", ids[0], ids[1]));
    // Sending its own name back with another change renames nothing.
    s.run("layout.update", &json!({"element": ids[0], "name": "A", "x": 30})).unwrap();
    s.run("layout.update", &json!({"element": ids[0], "name": "a"})).unwrap();
}

#[test]
fn a_name_with_spaces_from_a_file_addresses_its_own_element() {
    let (mut s, ids) = layout_with(&["A", "B"]);
    force_name(&mut s, ids[1], " A ");
    s.run("layout.removeElement", &json!({"element": " A "})).unwrap();
    assert_eq!(names(&s), ["A"]);
}

/// Layout selection keeps missing layouts, an unchosen layout and malformed selectors distinct.
#[test]
fn layout_selection_reports_the_cause_without_changing_the_project() {
    use rustgis_data::error::ErrorCode;
    let mut s = new_session(Project::default());
    let mut codes = Vec::new();
    for count in 0..=2 {
        if count > 0 {
            s.run("layout.new", &json!({"name": if count == 1 { "Atlas" } else { "Inset" }, "template": "blank"})).unwrap();
        }
        s.run("layout.close", &json!({})).unwrap();
        let mut cases = vec![
            (json!({"layout": "Missing"}), "error.layout-not-found", "no layout 'Missing'"),
            (json!({"layout": "0"}), "error.layout-not-found", "no layout '0'"),
            (json!({"layout": 9}), "error.layout-not-found", "no layout 9"),
            (json!({"layout": false}), "error.invalid-parameter", "layout must be a layout's name or index"),
            (json!({"layout": -1}), "error.invalid-parameter", "layout must be a layout's name or index"),
            (json!({"layout": 0.5}), "error.invalid-parameter", "layout must be a layout's name or index"),
        ];
        if count != 1 {
            cases.extend([
                (json!({}), "error.no-active-layout", "open a layout first"),
                (json!({"layout": null}), "error.no-active-layout", "open a layout first"),
            ]);
        }
        for (params, code, detail) in cases {
            for command in ["layout.activate", "layout.page"] {
                let before = serde_json::to_value(&s.project).unwrap();
                let history = (s.undo_labels().collect::<Vec<_>>(), s.redo_labels().collect::<Vec<_>>());
                let why = s.run(command, &params).unwrap_err();
                assert!(why.ends_with(detail), "{command}: {why}");
                codes.push((ErrorCode::from_message(&why).map(|c| c.spec().id), code));
                assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
                assert_eq!((s.undo_labels().collect::<Vec<_>>(), s.redo_labels().collect::<Vec<_>>()), history);
                assert_eq!(s.active_layout, None);
            }
        }
        if count > 0 {
            // A single layout is still the fallback; names ignore case and numbers are indices.
            for params in [json!({"layout": "aTlAs"}), json!({"layout": 0})] {
                assert_eq!(s.run("layout.activate", &params).unwrap()["layout"], 0);
                s.run("layout.close", &json!({})).unwrap();
            }
            if count == 1 {
                for params in [json!({}), json!({"layout": null})] {
                    assert_eq!(s.run("layout.activate", &params).unwrap()["layout"], 0);
                    s.run("layout.close", &json!({})).unwrap();
                }
            }
        }
    }
    assert!(codes.iter().all(|(actual, expected)| *actual == Some(*expected)), "{codes:?}");
}
