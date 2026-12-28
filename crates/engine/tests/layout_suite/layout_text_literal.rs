//! A layout text drawn as typed (#5303): `"literal": true` keeps `{date}` and the other dynamic
//! text as written, and `layout.publication` sets it on the credits it collects by itself.

use super::*;
use rustgis_map::layout::{ElementKind, Layout};

fn requires_literal(s: &Session) -> bool {
    let saved = serde_json::to_value(&s.project).unwrap();
    saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-text-literal")))
}

fn literal(l: &Layout, name: &str) -> Option<(String, bool)> {
    l.elements.iter().find(|e| e.name == name).and_then(|e| match &e.kind {
        ElementKind::Text { text, literal, .. } => Some((text.clone(), *literal)),
        _ => None,
    })
}

/// The words of a layout as its SVG export holds them.
fn svg(s: &mut Session, name: &str) -> String {
    let path = std::env::temp_dir().join(format!("rustgis-literal-{}-{name}.svg", std::process::id()));
    s.run("layout.export", &json!({"path": path})).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(&path).ok();
    text
}

#[test]
fn a_literal_text_is_drawn_as_typed() {
    let mut s = world();
    map_layout(&mut s);
    let id = s.run("layout.addElement", &json!({"kind": "text", "text": "By {map}", "literal": true, "w": 80})).unwrap()["element"].clone();
    assert!(requires_literal(&s));
    assert!(svg(&mut s, "typed").contains("By {map}"));
    s.run("layout.update", &json!({"element": id, "literal": false})).unwrap();
    assert!(!requires_literal(&s) && !svg(&mut s, "filled").contains("{map}"));
    s.run("edit.undo", &json!({})).unwrap();
    assert!(requires_literal(&s));
    // A layer statistic it can't fill in is no loss, as it doesn't try.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "text": "{count:Nowhere}"})).unwrap();
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("shows as written")));
    for (kind, value, said) in
        [("text", json!("typed"), "literal must be true or false"), ("legend", json!(true), "only text elements take literal")]
    {
        let e = s.run("layout.addElement", &json!({"kind": kind, "literal": value})).unwrap_err();
        assert!(e.contains(said), "{e}");
    }
}

/// The credits a publication collects are drawn as written; the author's own sources are filled in,
/// and credits without braces leave the project as an older reader opens it.
#[test]
fn collected_credits_are_literal_and_given_sources_are_not() {
    const AREA: [f64; 4] = [-38.62, -3.83, -38.47, -3.70];
    let mut s = world();
    s.run("layer.credit", &json!({"layer": "Countries", "credit": "Plain"})).unwrap();
    s.run("layout.publication", &json!({"profile": "a4-portrait", "extent": AREA})).unwrap();
    assert!(!literal(s.project.layouts.last().unwrap(), "Sources").unwrap().1 && !requires_literal(&s));
    s.run("layer.credit", &json!({"layer": "Countries", "credit": "Agency {map} {date}"})).unwrap();
    let r = s.run("layout.publication", &json!({"profile": "a4-portrait", "extent": AREA})).unwrap();
    let (text, on) = literal(s.project.layouts.last().unwrap(), "Sources").unwrap();
    assert!(text.contains("Agency {map} {date}") && on, "{text}: {r}");
    assert!(requires_literal(&s));
    s.run("layout.publication", &json!({"profile": "a4-portrait", "extent": AREA, "sources": ["Agency {map}"]})).unwrap();
    assert!(!literal(s.project.layouts.last().unwrap(), "Sources").unwrap().1);
    // Braces that aren't dynamic text are drawn as written by any reader, so nothing is required.
    let mut s = world();
    s.run("layer.credit", &json!({"layer": "Countries", "credit": "Fonte {IBGE}"})).unwrap();
    s.run("layout.publication", &json!({"profile": "a4-portrait", "extent": AREA})).unwrap();
    let (text, on) = literal(s.project.layouts.last().unwrap(), "Sources").unwrap();
    assert!(text.contains("Fonte {IBGE}") && !on && !requires_literal(&s), "{text}");
}

/// Dynamic text turned on again says what of it can't be filled in, as when it is typed.
#[test]
fn dynamic_text_turned_on_says_what_it_cant_fill_in() {
    let mut s = world();
    s.run("layout.new", &json!({"name": "S"})).unwrap();
    let r = s.run("layout.addElement", &json!({"kind": "text", "text": "{count:Nowhere}", "literal": true})).unwrap();
    let said = |s: &Session, mark| s.notices_since(mark).iter().any(|n| n.text.contains("Nowhere"));
    for (on, expected) in [(json!(true), false), (json!(false), true), (json!(null), false)] {
        let mark = s.notice_mark();
        s.run("layout.update", &json!({"element": r["element"], "literal": on})).unwrap();
        assert_eq!(said(&s, mark), expected, "literal {on}");
    }
}
