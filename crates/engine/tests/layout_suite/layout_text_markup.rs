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
    let one = "1 mark isn't read, so it is drawn as typed: {size=8} (a colour is {color=#RRGGBB}…{/color}; a size isn't read)";
    let (mut s, id) = texted(json!({"text": "**a** {size=8}b", "markup": true}));
    assert_eq!(said(&s), [one]);
    s.notices.clear();
    // Said again only when the text or its marks are given.
    update(&mut s, id, json!({"size": 14})).unwrap();
    assert!(said(&s).is_empty());
    update(&mut s, id, json!({"text": "{size=8}b{/size} {color=red}c{/color} {size=8}d"})).unwrap();
    let many = "5 marks aren't read, so they are drawn as typed: {size=8}, {/size}, {color=red}, {/color} (a colour is {color=#RRGGBB}…{/color}; a size isn't read)";
    assert_eq!(said(&s), [many]);
    s.notices.clear();
    let six: String = (1..=6).map(|n| format!("{{size={n}}}")).collect();
    update(&mut s, id, json!({"text": six})).unwrap();
    assert!(said(&s)[0].contains("{size=5}, … (a colour"), "{:?}", said(&s));
    s.notices.clear();
    // Marks that are read, and any mark while they are off, say nothing.
    update(&mut s, id, json!({"text": "{color=#ff0000}a{/color} * {scale}"})).unwrap();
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
