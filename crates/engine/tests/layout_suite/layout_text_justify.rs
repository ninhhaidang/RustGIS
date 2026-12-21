//! A justified layout text (#5198): `"align": "justify"` on a text, kept through a save and Undo,
//! said when it spreads nothing, and refused where nothing is justified.

use super::*;
use rustgis_map::layout::{ElementKind, TextAlign};

/// What the justified text without a wrap is told.
const UNWRAPPED: &str = "justify spreads only the lines a text's wrap breaks, and this text doesn't wrap, so its lines stay at the left; turn on wrap (\"wrap\": true) to spread them";

/// A map layout with a text of its own, added with `params`; the text's element id.
fn texted(params: Value) -> (Session, u64) {
    let mut s = world();
    map_layout(&mut s);
    let mut p = params;
    p["kind"] = json!("text");
    p["text"] = json!("Rivers carry water from the hills down to the sea, and the towns along their banks grew up at fords.");
    let id = s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap();
    (s, id)
}

/// The text `id`'s alignment and whether it is justified.
fn align(s: &Session, id: u64) -> (TextAlign, bool) {
    match s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == id).map(|e| &e.kind) {
        Some(ElementKind::Text { align, justify, .. }) => (*align, *justify),
        _ => panic!("a text"),
    }
}

fn update(s: &mut Session, id: u64, mut params: Value) -> Result<Value, String> {
    params["element"] = json!(id);
    s.run("layout.update", &params)
}

/// Whether the project, as saved, requires the justified text's capability.
fn requires_justify(s: &Session) -> bool {
    let saved = serde_json::to_value(&s.project).unwrap();
    saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-text-justify")))
}

fn said(s: &Session, text: &str) -> usize {
    s.notices.iter().filter(|n| n.text == text).count()
}

#[test]
fn a_text_is_justified_by_add_and_update_and_back_by_undo() {
    for given in ["justify", " JUSTIFY ", "Justify"] {
        let (s, id) = texted(json!({"align": given, "wrap": true}));
        assert_eq!(align(&s, id), (TextAlign::Left, true), "{given}");
        assert!(requires_justify(&s));
        assert_eq!(said(&s, UNWRAPPED), 0, "a wrapped text spreads");
    }
    let (mut s, id) = texted(json!({"wrap": true, "align": "center"}));
    assert!(!requires_justify(&s));
    let plain = s.project.layouts.clone();
    update(&mut s, id, json!({"align": "justify"})).unwrap();
    assert_eq!(align(&s, id), (TextAlign::Left, true));
    let saved = serde_json::to_value(&s.project.layouts[0]).unwrap();
    let kind = &saved["elements"].as_array().unwrap().iter().find(|e| e["id"] == json!(id)).unwrap()["kind"]["Text"];
    assert_eq!((kind["justify"].clone(), kind.get("align")), (json!(true), None), "saved left and justified");
    // Other keys keep it; another alignment ends it.
    update(&mut s, id, json!({"italic": true, "align": null})).unwrap();
    assert_eq!(align(&s, id), (TextAlign::Left, true));
    update(&mut s, id, json!({"align": "right"})).unwrap();
    assert_eq!(align(&s, id), (TextAlign::Right, false));
    assert!(!requires_justify(&s));
    for _ in 0..3 {
        s.run("edit.undo", &json!({})).unwrap();
    }
    assert_eq!(s.project.layouts, plain, "each change one undo step");
    s.run("edit.redo", &json!({})).unwrap();
    assert_eq!(align(&s, id), (TextAlign::Left, true));
}

/// A justified text goes through a save and reopens justified; the saved project requires the
/// capability, so an older reader refuses it instead of drawing its lines unspread.
#[test]
fn a_justified_text_goes_through_a_save() {
    let (s, id) = texted(json!({"align": "justify", "wrap": true}));
    let text = serde_json::to_string(&s.project).unwrap();
    let back = Project::from_json(&text).unwrap();
    assert_eq!(back.layouts[0], s.project.layouts[0]);
    let s2 = new_session(back);
    assert_eq!(align(&s2, id), (TextAlign::Left, true));
    // One saved without it reads as before.
    let mut plain: Value = serde_json::from_str(&text).unwrap();
    for e in plain["layouts"][0]["elements"].as_array_mut().unwrap() {
        if let Some(t) = e["kind"].get_mut("Text") {
            t.as_object_mut().unwrap().remove("justify");
        }
    }
    plain["requires"] = json!([]);
    let read = Project::from_json(&plain.to_string()).unwrap();
    assert!(!new_session(read).project.layouts[0].elements.iter().any(|e| e.kind.text_justifies()));
}

/// Justified but not wrapped, no line is spread, and the command says so: when it is asked for,
/// and when the wrap is taken off a justified text; not when the wrap is on.
#[test]
fn a_justified_text_without_a_wrap_is_said() {
    let (s, id) = texted(json!({"align": "justify"}));
    assert_eq!(align(&s, id), (TextAlign::Left, true));
    assert_eq!(said(&s, UNWRAPPED), 1);
    let (mut s, id) = texted(json!({"align": "justify", "wrap": true}));
    update(&mut s, id, json!({"wrap": false})).unwrap();
    assert_eq!(said(&s, UNWRAPPED), 1);
    s.notices.clear();
    update(&mut s, id, json!({"size": 14})).unwrap();
    assert_eq!(said(&s, UNWRAPPED), 0, "said once, when it is set");
    update(&mut s, id, json!({"wrap": true})).unwrap();
    assert_eq!(said(&s, UNWRAPPED), 0);
}

/// A bad alignment names the four a layout text takes and changes nothing.
#[test]
fn a_bad_alignment_is_refused() {
    let (mut s, id) = texted(json!({"wrap": true}));
    let before = serde_json::to_value(&s.project).unwrap();
    for (bad, err) in [
        (json!("justified"), "unknown alignment 'justified' (left, center, right or justify)"),
        (json!(""), "unknown alignment '' (left, center, right or justify)"),
        (json!(false), "align must be left, center, right or justify"),
        (json!(0), "align must be left, center, right or justify"),
        (json!(f64::MAX), "align must be left, center, right or justify"),
        (json!(["justify"]), "align must be left, center, right or justify"),
        (json!({"justify": true}), "align must be left, center, right or justify"),
    ] {
        assert_eq!(update(&mut s, id, json!({"align": bad})).unwrap_err(), err, "{bad}");
        assert_eq!(s.run("layout.addElement", &json!({"kind": "text", "align": bad})).unwrap_err(), err, "{bad}");
    }
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
}

/// A text graphic on the map isn't justified: refused, naming the three it takes. A layout's
/// other kinds take no alignment, justify no more than another.
#[test]
fn justify_is_refused_where_it_isnt_drawn() {
    let mut s = world();
    let err = s.run("graphics.add", &json!({"shape": "text", "points": [[0, 0]], "text": "Sea", "align": "justify"})).unwrap_err();
    assert_eq!(err, "align 'justify' is only for a layout text; a text graphic is left, center or right");
    map_layout(&mut s);
    let before = serde_json::to_value(&s.project).unwrap();
    for kind in ["legend", "table", "northArrow", "scaleBar"] {
        let err = s.run("layout.addElement", &json!({"kind": kind, "align": "justify"})).unwrap_err();
        assert!(err.contains("align"), "{kind}: {err}");
    }
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
    for e in s.project.layouts[0].elements.clone().iter().filter(|e| !matches!(e.kind, ElementKind::Text { .. })) {
        let err = s.run("layout.update", &json!({"element": e.id, "align": " Justify "})).unwrap_err();
        assert_eq!(err, r#"only text elements are justified ("align": "justify")"#, "{}", e.kind.code());
    }
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
}

/// The help the Assistant and MCP read names the new alignment.
#[test]
fn the_help_names_justify() {
    let s = world();
    let help = s.registry.get("layout.addElement").unwrap().params;
    assert!(help.contains(r#""align"?: "left"|"center"|"right"|"justify""#), "{help}");
    let help = s.registry.get("layout.update").unwrap().params;
    assert!(help.contains(r#""align"?: as in layout.addElement ("justify" too)"#), "{help}");
}
