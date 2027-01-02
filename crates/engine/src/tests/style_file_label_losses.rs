//! What `style.add` says of the label settings a style file loses as it is read, as a project's
//! own styles say (#4706).

use rustgis_data::loss::LossCode;
use serde_json::{Value, json};

use crate::Session;

/// The notices given since `mark`.
fn said(s: &Session, mark: u64) -> Vec<String> {
    s.notices_since(mark).iter().map(|n| n.text.clone()).collect()
}

/// A world's "Cities" style, named "Towns", as a style file holds it.
fn style() -> Value {
    let mut s = super::world();
    s.run("style.new", &json!({"layer": "Cities", "name": "Towns"})).unwrap();
    serde_json::to_value(&s.project.styles[0]).unwrap()
}

/// `styles` as a style file: under `styles` with the format, or (`bare`) a list.
fn style_file(bare: bool, styles: Vec<Value>) -> String {
    let file = if bare { json!(styles) } else { json!({"format": crate::project::FORMAT, "styles": styles}) };
    serde_json::to_string(&file).unwrap()
}

/// `style` with its labels' `key` set to `value`.
fn with(mut style: Value, key: &str, value: Value) -> Value {
    style["labels"][key] = value;
    style
}

/// Adds `text` to a new world: the notices it gives.
fn add(text: &str) -> (Session, u64) {
    let mut s = super::world();
    let mark = s.notice_mark();
    s.run("style.add", &json!({"text": text})).unwrap();
    (s, mark)
}

/// The notices since `mark` with `code`.
fn coded(s: &Session, mark: u64, code: LossCode) -> Vec<String> {
    s.notices_since(mark).iter().filter(|n| n.loss() == Some(code)).map(|n| n.text.clone()).collect()
}

/// A malformed callout line and label weight in a style file are said, the callout line with its
/// code, whether the file lists its styles bare or under `styles`, and whatever the wrong type.
#[test]
fn a_style_file_with_malformed_label_settings_says_them() {
    for bare in [false, true] {
        for (line, weight) in [(json!("bad"), json!("heavy")), (json!(true), json!([1])), (json!(["x"]), json!(true))] {
            let bad = with(with(style(), "callout_from", line.clone()), "weight", weight.clone());
            let (s, mark) = add(&style_file(bare, vec![bad]));
            let lines = coded(&s, mark, LossCode::DroppedCalloutLine);
            assert_eq!(lines.len(), 1, "bare {bare}, {line}: {:?}", said(&s, mark));
            assert!(lines[0].contains("1 callout line setting(s) that didn't read dropped while opening the style file"), "{}", lines[0]);
            let weights = "1 label weight(s) not a whole number from 0 to 10 adjusted while opening the style file";
            assert!(
                coded(&s, mark, LossCode::ChangedRepaired).iter().any(|n| n.contains(weights)),
                "bare {bare}, {weight}: {:?}",
                said(&s, mark)
            );
            // The style is still added, its malformed settings read as the reader takes them.
            let style = s.project.styles.iter().find(|t| t.name == "Towns").unwrap();
            assert!(style.labels.default.callout_from.is_none());
        }
    }
}

/// A style file whose labels all read, or set a callout line and weight to null (none), says
/// nothing of them.
#[test]
fn a_clean_style_file_says_no_label_losses() {
    for bare in [false, true] {
        let nulls = with(with(style(), "callout_from", Value::Null), "weight", Value::Null);
        for styles in [vec![style()], vec![nulls]] {
            let (s, mark) = add(&style_file(bare, styles));
            let notices = s.notices_since(mark);
            assert!(notices.iter().all(|n| n.loss().is_none()), "bare {bare}: {:?}", said(&s, mark));
            assert!(!notices.iter().any(|n| n.text.contains("the style file")), "bare {bare}: {:?}", said(&s, mark));
        }
    }
}

/// Only the styles added are audited: one a later style of the same name replaces, or one past the
/// styles a file adds, says nothing of its labels; the later one does.
#[test]
fn a_style_file_says_only_the_label_losses_of_the_styles_it_adds() {
    let bad = with(style(), "callout_from", json!("bad"));
    let (s, mark) = add(&style_file(true, vec![bad.clone(), style()]));
    assert!(coded(&s, mark, LossCode::DroppedCalloutLine).is_empty(), "{:?}", said(&s, mark));
    assert!(said(&s, mark).iter().any(|n| n.contains("1 style(s) replaced by a later one")), "{:?}", said(&s, mark));
    let (s, mark) = add(&style_file(true, vec![style(), bad.clone()]));
    assert_eq!(coded(&s, mark, LossCode::DroppedCalloutLine).len(), 1, "{:?}", said(&s, mark));

    // Past the first 1000 styles.
    let clean = style();
    let mut styles: Vec<Value> = (0..1000)
        .map(|i| {
            let mut v = clean.clone();
            v["name"] = json!(format!("S{i}"));
            v
        })
        .collect();
    styles.push(bad);
    let (s, mark) = add(&style_file(false, styles));
    assert!(coded(&s, mark, LossCode::DroppedCalloutLine).is_empty(), "{:?}", said(&s, mark));
    assert!(said(&s, mark).iter().any(|n| n.contains("the first 1000 of the file's 1001 styles are added")), "{:?}", said(&s, mark));
}

/// A label class written as a list, in the reader's own field order, says nothing it doesn't
/// lose: its field, size and bold aren't taken for a callout, a callout line or a distance. Its
/// settings past the name aren't checked, and that is said, with a count: so a bad setting in it
/// (`stack` at its 15th place) isn't passed over unsaid.
#[test]
fn a_style_file_with_a_class_written_as_a_list_says_it_isnt_checked_and_no_false_losses() {
    let short = json!(["Extra", true, null, "name", 12, [0, 0, 0, 255], false, false]);
    let bad_stack = json!(["Extra", true, null, "name", 12, [0, 0, 0, 255], false, false, null, null, null, null, "Auto", false, "bad"]);
    for class in [short, bad_stack] {
        let listed = with(style(), "classes", json!([class]));
        let (s, mark) = add(&style_file(true, vec![listed]));
        let style = s.project.styles.iter().find(|t| t.name == "Towns").unwrap();
        assert_eq!(style.labels.classes.len(), 1, "the class is read");
        assert!(s.notices_since(mark).iter().all(|n| n.loss().is_none()), "{:?}", said(&s, mark));
        let notes: Vec<String> = said(&s, mark).into_iter().filter(|n| n.contains("the style file")).collect();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("1 label class(es) written as a list, their settings past the name not checked"), "{notes:?}");
    }
}

/// A style written as a list (name, geometry, renderer, labels, transparency) isn't audited, said
/// with a count, and doesn't stop the audit of the others: one a later object of its name
/// replaces says nothing, and the object's losses are said.
#[test]
fn a_style_file_with_a_style_written_as_a_list_says_it_and_still_audits_the_others() {
    let v = style();
    let listed = json!([v["name"], v["geometry"], v["renderer"], v["labels"], v["transparency"]]);
    let bad = with(style(), "callout_from", json!("bad"));
    let (s, mark) = add(&style_file(true, vec![listed.clone(), bad]));
    assert_eq!(coded(&s, mark, LossCode::DroppedCalloutLine).len(), 1, "{:?}", said(&s, mark));
    assert!(!said(&s, mark).iter().any(|n| n.contains("written as a list") || n.contains("couldn't be checked")), "{:?}", said(&s, mark));
    // Added on its own, it is said.
    let (s, mark) = add(&style_file(true, vec![listed]));
    assert!(s.project.styles.iter().any(|t| t.name == "Towns"));
    let notes = said(&s, mark);
    assert!(notes.iter().any(|n| n.contains("1 style(s) written as a list, their label settings not checked")), "{notes:?}");
}

/// A member a style doesn't hold, which the reader ignores, doesn't stop the audit: its labels'
/// losses are still said.
#[test]
fn a_style_file_with_an_odd_layer_member_still_says_its_label_losses() {
    let mut odd = with(style(), "callout_from", json!("bad"));
    odd["diagram"] = json!("odd");
    odd["reference_scale"] = json!({"odd": true});
    let (s, mark) = add(&style_file(false, vec![odd]));
    assert_eq!(coded(&s, mark, LossCode::DroppedCalloutLine).len(), 1, "{:?}", said(&s, mark));
    assert!(!said(&s, mark).iter().any(|n| n.contains("couldn't be checked")), "{:?}", said(&s, mark));
}

/// A list-form label class that carries valid moved-label entries must not offset and hide a
/// dropped moved-label entry in Default (or another audited class).
#[test]
fn a_list_form_class_with_moved_labels_does_not_hide_a_dropped_move_in_another_class() {
    // Positional `LabelClass` up to `moved` (index 43) holding one valid moved label.
    let listed_with_move = json!([
        "Extra",
        true,
        null,
        "name",
        12,
        [0, 0, 0, 255],
        false,
        false,
        null,
        null,
        null,
        null,
        "Auto",
        false,
        false,
        null,
        false,
        null,
        null,
        null,
        0.0,
        [0.0, 0.0],
        null,
        null,
        0,
        "Left",
        null,
        0.0,
        null,
        false,
        5,
        null,
        false,
        2.0,
        null,
        null,
        null,
        null,
        null,
        null,
        "Off",
        {},
        null,
        [{"id": 1, "at": [10.0, 20.0]}]
    ]);
    let s_bad = with(with(style(), "moved", json!([{"id": 2, "at": [999.0, 999.0]}])), "classes", json!([listed_with_move]));
    let (s, mark) = add(&style_file(true, vec![s_bad]));
    let kept = s.project.styles.iter().find(|t| t.name == "Towns").unwrap();
    assert_eq!(kept.labels.classes.len(), 1);
    assert_eq!(kept.labels.classes[0].moved.len(), 1, "the list-form class kept its moved label");
    assert!(kept.labels.default.moved.is_empty(), "Default's out-of-range moved label was dropped");
    let notes = coded(&s, mark, LossCode::ChangedRepaired);
    assert!(
        notes
            .iter()
            .any(|n| n.contains("1 invalid, duplicate or excess moved-label entry/setting(s) ignored while opening the style file")),
        "{:?}",
        said(&s, mark)
    );
    // Settings left unchecked aren't a loss: a plain notice.
    let unchecked = "1 label class(es) written as a list, their settings past the name not checked";
    assert!(said(&s, mark).iter().any(|n| n.contains(unchecked)), "{:?}", said(&s, mark));
    assert!(!notes.iter().any(|n| n.contains(unchecked)), "{notes:?}");
}

/// A duplicate list-form class that the reader drops is not counted in the unchecked-list notice.
#[test]
fn a_dropped_duplicate_list_form_class_is_not_counted_as_unchecked() {
    let class = json!(["Extra", true, null, "name", 12, [0, 0, 0, 255], false, false]);
    let listed = with(style(), "classes", json!([class.clone(), class]));
    let (s, mark) = add(&style_file(true, vec![listed]));
    let kept = s.project.styles.iter().find(|t| t.name == "Towns").unwrap();
    assert_eq!(kept.labels.classes.len(), 1);
    let notes = said(&s, mark);
    assert!(notes.iter().any(|n| n.contains("1 label class(es) written as a list, their settings past the name not checked")), "{notes:?}");
    assert!(
        notes.iter().any(|n| n.contains("1 label class(es) with no name, or the name of an earlier class or of Default, dropped")),
        "{notes:?}"
    );
}

/// An extra layer added during repair (such as a converted COG raster with a fresh id placed
/// before a feature layer) must not consume the feature layer's raw entry and cause a false
/// moved-label loss notice.
#[test]
fn a_generated_layer_before_a_feature_layer_causes_no_false_moved_label_loss() {
    let mut s = super::world();
    let city = s.map_mut().layers.iter_mut().find(|l| l.name == "Cities").unwrap();
    city.labels.default.moved.push(rustgis_map::symbology::MovedLabel { id: 1, at: [10.0, 20.0], line: None });
    let saved_map = s.map().clone();
    let text = serde_json::to_string(&saved_map).unwrap();

    // Simulate a generated layer inserted before existing layers with a fresh id and new name.
    let mut repaired = saved_map;
    let mut extra = repaired.layers[0].clone();
    extra.id = repaired.layers.iter().map(|l| l.id).max().unwrap_or(0) + 100;
    extra.name = "Generated COG".into();
    extra.labels.default.moved.clear();
    repaired.layers.insert(0, extra);

    let notices = crate::project::label_losses::map_notices(&text, &repaired, false, false);
    assert!(notices.is_empty(), "{notices:?}");
}

/// A `slide` that isn't true or false is read as off, and that is said, for the Default class and
/// the others; one that is says nothing.
#[test]
fn a_damaged_slide_is_said() {
    let class = |value: Value| {
        let mut s = style();
        let mut c = s["labels"].clone();
        c["name"] = json!("Extra");
        c["enabled"] = json!(true);
        c["slide"] = value;
        s["labels"]["classes"] = json!([c]);
        s
    };
    let of = |styled: Value| {
        let (s, mark) = add(&style_file(true, vec![styled]));
        said(&s, mark).iter().filter(|n| n.contains("1 \"slide along the line\" label setting(s)")).count()
    };
    for (value, notices) in [(json!("yes"), 1), (json!(true), 0), (json!(false), 0)] {
        assert_eq!(of(with(style(), "slide", value.clone())), notices, "{value}");
        assert_eq!(of(class(value.clone())), notices, "a class's {value}");
    }
}
