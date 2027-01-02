//! A line gradient's colours set by expression (#2524).

use crate::common::new_session;
use rustgis_engine::{Session, sample};
use serde_json::{Value, json};

/// `layer.symbolBy` sets each end of a line's gradient by expression and takes it off, says when no
/// stroke has a gradient to take it, and refuses one on another kind of layer. Deleting the field
/// one reads removes it, said.
#[test]
fn a_gradients_ends_are_set_by_expression() {
    let mut s = new_session(sample::world_project());
    let said = |s: &mut Session, cmd: &str, p: Value| {
        let mark = s.notice_mark();
        let r = s.run(cmd, &p).unwrap();
        (r, s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>())
    };
    let by = |s: &Session| s.map().layer_by_name("Rivers").unwrap().symbol_by.clone();
    let undrawn = "Rivers: the gradient colours are kept but not drawn: none of its strokes is drawn with a gradient";
    let (r, notes) = said(&mut s, "layer.symbolBy", json!({"layer": "Rivers", "gradientFrom": "'red'"}));
    assert_eq!((r["gradientFrom"].as_str(), r["gradientTo"].as_str(), notes), (Some("'red'"), None, vec![undrawn.to_string()]));
    // A gradient that an arrow leaves undrawn takes none either.
    let ends = json!({"from": "#FF0000", "to": "#0000FF"});
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": [{"gradient": ends, "arrow": {}}]})).unwrap();
    let (_, notes) = said(&mut s, "layer.symbolBy", json!({"layer": "Rivers", "gradientFrom": "'red'"}));
    assert_eq!(notes, [undrawn]);
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": [{"gradient": ends}]})).unwrap();
    let field = s.map().layer_by_name("Rivers").unwrap().dataset.fields[0].name.clone();
    let to = format!("if(\"{field}\" IS NULL, 'red', 'blue')");
    let (_, notes) = said(&mut s, "layer.symbolBy", json!({"layer": "Rivers", "gradientFrom": null, "gradientTo": to}));
    assert_eq!((by(&s).gradient_from, by(&s).gradient_to, notes), (None, Some(to), Vec::new()));
    for (p, says) in [
        (json!({"layer": "Cities", "gradientTo": "'red'"}), "gradientTo works on line layers"),
        (json!({"layer": "Countries", "gradientFrom": "'red'"}), "gradientFrom works on line layers"),
        (json!({"layer": "Rivers", "gradientTo": "nosuch + 1"}), "gradientTo: "),
    ] {
        let e = s.run("layer.symbolBy", &p).unwrap_err();
        assert!(e.contains(says), "{p}: {e}");
    }
    let (_, notes) = said(&mut s, "edit.deleteField", json!({"layer": "Rivers", "field": field}));
    assert_eq!(by(&s).gradient_to, None);
    let gone = format!("Rivers: its symbol's gradient's last colour expression read the deleted field {field}, so it is removed");
    assert!(notes.contains(&gone), "{notes:?}");
}
