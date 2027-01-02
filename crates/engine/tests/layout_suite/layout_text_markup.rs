//! A layout text with its inline marks read (#5198): `"markup": true` on a text, kept through a
//! save and Undo, its unread marks said, and refused where there is no text.

use super::*;
use rustgis_map::layout::ElementKind;

/// A map layout with a text of its own, added with `params`; the text's element id.
fn texted(params: Value) -> (Session, u64) {
    let mut s = world();
    map_layout(&mut s);
    let mut p = params;
    p["kind"] = json!("text");
    let id = s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap();
    (s, id)
}

fn update(s: &mut Session, id: u64, mut params: Value) -> Result<Value, String> {
    params["element"] = json!(id);
    s.run("layout.update", &params)
}

fn reads(s: &Session, id: u64) -> bool {
    s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == id).unwrap().kind.text_reads_markup()
}

fn requires_markup(s: &Session) -> bool {
    let saved = serde_json::to_value(&s.project).unwrap();
    saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-text-markup")))
}

/// The notices about marks.
fn said(s: &Session) -> Vec<&str> {
    s.notices.iter().map(|n| n.text.as_str()).filter(|t| t.contains("drawn as typed")).collect()
}

#[test]
fn marks_are_read_by_add_and_update_kept_by_a_save_and_undone() {
    for on in [json!(true), json!("true")] {
        let (s, id) = texted(json!({"text": "Pico **2.892 m**", "markup": on}));
        assert!(reads(&s, id) && requires_markup(&s) && said(&s).is_empty());
        let back = Project::from_json(&serde_json::to_string(&s.project).unwrap()).unwrap();
        assert_eq!(back.layouts[0], s.project.layouts[0]);
    }
    let (mut s, id) = texted(json!({"text": "Pico **2.892 m**"}));
    assert!(!reads(&s, id) && !requires_markup(&s));
    assert!(!serde_json::to_string(&s.project.layouts).unwrap().contains("markup"), "left out when off");
    let plain = s.project.layouts.clone();
    update(&mut s, id, json!({"markup": true})).unwrap();
    assert!(reads(&s, id) && requires_markup(&s));
    update(&mut s, id, json!({"size": 14, "markup": null})).unwrap();
    assert!(reads(&s, id), "other keys and null keep it");
    update(&mut s, id, json!({"markup": false})).unwrap();
    assert!(!reads(&s, id) && !requires_markup(&s));
    for _ in 0..3 {
        s.run("edit.undo", &json!({})).unwrap();
    }
    assert_eq!(s.project.layouts, plain, "each change one undo step");
    s.run("edit.redo", &json!({})).unwrap();
    assert!(reads(&s, id));
}

#[test]
fn marks_in_braces_not_read_are_said() {
    let forms = "(a colour is {color=#RRGGBB}…{/color}; a size is {size=8}…{/size}, from 2 to 400 points)";
    let one = format!("1 mark isn't read, so it is drawn as typed: {{size=8}} {forms}");
    let (mut s, id) = texted(json!({"text": "**a** {size=8}b", "markup": true}));
    assert_eq!(said(&s), [one]);
    s.notices.clear();
    // Said again only when the text or its marks are given.
    update(&mut s, id, json!({"size": 14})).unwrap();
    assert!(said(&s).is_empty());
    update(&mut s, id, json!({"text": "{size=1}b{/size} {color=red}c{/color} {size=1}d"})).unwrap();
    let many = format!("5 marks aren't read, so they are drawn as typed: {{size=1}}, {{/size}}, {{color=red}}, {{/color}} {forms}");
    assert_eq!(said(&s), [many]);
    s.notices.clear();
    let six: String = (1..=6).map(|n| format!("{{size={n}}}")).collect();
    update(&mut s, id, json!({"text": six})).unwrap();
    assert!(said(&s)[0].contains("{size=5}, … (a colour"), "{:?}", said(&s));
    s.notices.clear();
    // Marks that are read, and any mark while they are off, say nothing.
    update(&mut s, id, json!({"text": "{color=#ff0000}a{/color} * {scale} {size=8}b{/size}"})).unwrap();
    update(&mut s, id, json!({"text": "{size=8}", "markup": false})).unwrap();
    assert!(said(&s).is_empty());
}

#[test]
fn a_bad_markup_or_another_kind_is_refused() {
    let (mut s, id) = texted(json!({"text": "a"}));
    let before = serde_json::to_value(&s.project).unwrap();
    for bad in [json!("marks"), json!(2), json!([true]), json!({"on": true})] {
        assert_eq!(update(&mut s, id, json!({"markup": bad})).unwrap_err(), "markup must be true or false", "{bad}");
        assert_eq!(s.run("layout.addElement", &json!({"kind": "text", "markup": bad})).unwrap_err(), "markup must be true or false");
    }
    for kind in ["legend", "table", "northArrow", "scaleBar", "rectangle"] {
        assert!(s.run("layout.addElement", &json!({"kind": kind, "markup": true})).unwrap_err().contains("markup"), "{kind}");
    }
    for e in s.project.layouts[0].elements.clone().iter().filter(|e| !matches!(e.kind, ElementKind::Text { .. })) {
        let err = s.run("layout.update", &json!({"element": e.id, "markup": true})).unwrap_err();
        assert_eq!(err, "only text elements take markup", "{}", e.kind.code());
    }
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
}

/// The help the Assistant and MCP read names the marks.
#[test]
fn the_help_names_markup() {
    let s = world();
    let help = s.registry.get("layout.addElement").unwrap().params;
    assert!(help.contains(r#""markup"?: bool"#) && help.contains("{color=#A8431F}...{/color}"), "{help}");
    assert!(s.registry.get("layout.update").unwrap().params.contains(r#""markup"?: bool"#));
}

/// What `document` says it needs of its reader.
fn requires_size(document: &str) -> bool {
    let document: Value = serde_json::from_str(document).unwrap();
    document["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-text-markup-size")))
}

/// Size marks with nothing between them are taken out of the drawn text, so a reader without them
/// draws the page otherwise: the project needs one that has them, and opens the same in it.
#[test]
fn a_size_with_nothing_in_it_is_required_and_read_again() {
    let text = "Before{size=8}{/size}After";
    let (mut s, id) = texted(json!({"text": text, "markup": true}));
    let saved = serde_json::to_string(&s.project).unwrap();
    assert!(requires_size(&saved));
    assert!(said(&s).is_empty());
    let again = Session::new(Project::from_json(&saved).unwrap());
    assert!(reads(&again, id));
    assert!(requires_size(&serde_json::to_string(&again.project).unwrap()));
    let kind = |s: &Session| s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == id).unwrap().kind.clone();
    assert_eq!(kind(&again), kind(&s));
    let parts = rustgis_map::layout::read_markup(text).parts;
    assert_eq!(parts.iter().map(|p| p.text.as_str()).collect::<String>(), "BeforeAfter");
    update(&mut s, id, json!({"markup": false})).unwrap();
    assert!(!requires_size(&serde_json::to_string(&s.project).unwrap()));
}

/// A task that only turns `markup` on says it needs the size mark: the element it names is found
/// when it runs, in whichever layout is open, and its text may hold the mark.
#[test]
fn a_task_that_turns_marks_on_requires_size_and_runs_on_the_text_there() {
    let dir = std::env::temp_dir().join(format!("rustgis-5198-task-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let step = json!({"title": "Marks", "command": "layout.update", "params": {"element": "Subtitle", "markup": true}});
    let mut s = world();
    s.run("task.new", &json!({"name": "Marks on", "steps": [step]})).unwrap();
    assert!(requires_size(&serde_json::to_string(&s.project).unwrap()));
    let path = dir.join("marks.rgistask");
    s.run("task.save", &json!({"task": "Marks on", "path": path})).unwrap();
    let task = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    assert!(requires_size(&task), "{task}");

    let (mut s, id) = texted(json!({"text": "Land cover {size=8}2026{/size}"}));
    update(&mut s, id, json!({"name": "Subtitle"})).unwrap();
    assert!(!reads(&s, id) && !requires_size(&serde_json::to_string(&s.project).unwrap()));
    // A task from a file may not change a layout, whatever it needs: only one of the project's own runs.
    let refused = s.run("task.import", &json!({"text": task})).unwrap_err();
    assert!(refused.contains("which imported tasks can't do"), "{refused}");
    s.run("task.new", &json!({"name": "Marks on", "steps": [step]})).unwrap();
    s.run("task.run", &json!({"task": "Marks on"})).unwrap();
    assert!(reads(&s, id));
    assert!(said(&s).is_empty(), "{:?}", said(&s));
}
