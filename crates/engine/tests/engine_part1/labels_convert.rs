use crate::common::world;
use serde_json::{Value, json};

/// Labels along lines converted to annotation become upright points on their lines, and the
/// conversion says how many lost their angle, curve and distance from the line; points' labels
/// lose none of that, and say nothing (#1187).
#[test]
fn converting_labels_along_lines_says_what_they_lose() {
    let mut s = world();
    s.run("labels.enable", &json!({"layer": "Rivers", "on": true})).unwrap();
    s.run("labels.placement", &json!({"layer": "Rivers", "position": "parallel", "lineOffset": 6})).unwrap();
    let mark = s.notice_mark();
    let n = s.run("labels.convert", &json!({"layer": "Rivers"})).unwrap()["annotations"].as_u64().unwrap();
    assert!(n > 0);
    let said: Vec<String> = s.notices_since(mark).iter().map(|x| x.text.clone()).collect();
    let expected = format!(
        "Rivers Annotation: {n} label(s) along lines made upright points at their lines' middle vertex, no longer laid along the line"
    );
    assert!(said.contains(&expected), "{said:?}");
    assert!(said.iter().all(|t| !t.contains("repeats")), "none repeated: {said:?}");
    // The annotation's labels aren't along a line, so they keep no distance from one.
    let annotation = s.map().layer_by_name("Rivers Annotation").unwrap();
    assert_eq!(annotation.labels.default.line_offset, 0.0);
    // Repeated along their lines, each converts once (as many annotations), and says so.
    s.run("edit.undo", &Value::Null).unwrap();
    s.run("labels.placement", &json!({"layer": "Rivers", "repeat": 144})).unwrap();
    let mark = s.notice_mark();
    let repeated = s.run("labels.convert", &json!({"layer": "Rivers"})).unwrap()["annotations"].as_u64().unwrap();
    assert_eq!(repeated, n, "one annotation a label, however many repeats it drew");
    let said: Vec<String> = s.notices_since(mark).iter().map(|x| x.text.clone()).collect();
    assert!(said.contains(&format!("Rivers Annotation: {n} label(s) whose class repeats along lines converted once each")), "{said:?}");
    let mark = s.notice_mark();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    assert!(s.notices_since(mark).iter().all(|x| !x.text.contains("along lines")), "{:?}", s.notices_since(mark));
}
