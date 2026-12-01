//! A legend laid in one row (#3487).

use super::*;

/// A world layout and its legend.
fn laid_out() -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id.into();
    (s, legend)
}

/// A saved setting of the legend.
fn saved(s: &Session, legend: u64, key: &str) -> Value {
    let e = s.project.layouts[0].element(legend as u32).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Legend"][key].clone()
}

const SET_BY_ONE_ROW: &str = "oneRow sets the legend's columns";

#[test]
fn a_legend_takes_one_row_in_one_undo_step() {
    let (mut s, legend) = laid_out();
    assert_eq!(saved(&s, legend, "one_row"), Value::Null);
    let depth = s.undo_depth();
    s.run("layout.update", &json!({"element": legend, "oneRow": true})).unwrap();
    assert_eq!(saved(&s, legend, "one_row"), json!(true));
    assert_eq!(s.undo_depth(), depth + 1);
    // `null` leaves it as it is.
    s.run("layout.update", &json!({"element": legend, "oneRow": null, "title": "Key"})).unwrap();
    assert_eq!(saved(&s, legend, "one_row"), json!(true));
    s.run("layout.update", &json!({"element": legend, "oneRow": false})).unwrap();
    assert_eq!(saved(&s, legend, "one_row"), Value::Null);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(saved(&s, legend, "one_row"), json!(true));
}

#[test]
fn a_legend_is_added_in_one_row() {
    let (mut s, _) = laid_out();
    s.run("layout.addElement", &json!({"kind": "legend", "oneRow": true, "columns": 1, "fit": "adjustSize"})).unwrap();
    let added = s.project.layouts[0].elements.last().unwrap().id.into();
    assert_eq!(saved(&s, added, "one_row"), json!(true));
}

#[test]
fn what_one_row_cannot_take_is_refused_and_changes_nothing() {
    let (mut s, legend) = laid_out();
    let frame = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap().id;
    for (command, p, said) in [
        ("layout.update", json!({"element": legend, "oneRow": "yes"}), "oneRow is true or false"),
        ("layout.update", json!({"element": legend, "oneRow": true, "columns": 2}), SET_BY_ONE_ROW),
        ("layout.update", json!({"element": legend, "oneRow": true, "columnBreaks": ["Rivers"]}), SET_BY_ONE_ROW),
        ("layout.update", json!({"element": legend, "oneRow": true, "fit": "adjustColumns"}), SET_BY_ONE_ROW),
        ("layout.update", json!({"element": legend, "oneRow": true, "fit": "adjustColumnsAndSize"}), SET_BY_ONE_ROW),
        ("layout.addElement", json!({"kind": "legend", "oneRow": true, "columns": 3}), SET_BY_ONE_ROW),
        ("layout.update", json!({"element": frame, "oneRow": true}), "only legends take oneRow"),
        ("layout.addElement", json!({"kind": "northArrow", "oneRow": false}), "only legends take oneRow"),
    ] {
        let before = serde_json::to_value(&s.project).unwrap();
        let undo = s.undo_label();
        let err = s.run(command, &p).expect_err(&p.to_string()).to_string();
        assert!(err.contains(said), "{p}: {err}");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{p}");
        assert_eq!(s.undo_label(), undo, "{p}");
    }
}

#[test]
fn columns_and_one_row_are_taken_only_one_at_a_time() {
    let (mut s, legend) = laid_out();
    // A legend in columns of its own, or broken into them, names what the call must change.
    for held in [json!({"columns": 3}), json!({"columnBreaks": ["Rivers"]}), json!({"fit": "adjustColumns"})] {
        let mut p = held.clone();
        p["element"] = json!(legend);
        s.run("layout.update", &p).unwrap();
        let err = s.run("layout.update", &json!({"element": legend, "oneRow": true})).unwrap_err().to_string();
        assert!(err.contains(SET_BY_ONE_ROW), "{held}: {err}");
        s.run("layout.update", &json!({"element": legend, "oneRow": true, "columns": 1, "columnBreaks": [], "fit": "manual"})).unwrap();
        // In one row, the others are refused until it is taken off, by the same call or before.
        let err = s.run("layout.update", &p).unwrap_err().to_string();
        assert!(err.contains(SET_BY_ONE_ROW), "{held}: {err}");
        p["oneRow"] = json!(false);
        s.run("layout.update", &p).unwrap();
        s.run("layout.update", &json!({"element": legend, "columns": 1, "columnBreaks": [], "fit": "manual"})).unwrap();
    }
}

#[test]
fn one_row_requires_its_capability_wherever_it_is_saved() {
    let (mut s, legend) = laid_out();
    let lists = |v: Value| v["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-legend-one-row")));
    assert!(!lists(serde_json::to_value(&s.project).unwrap()));
    let plain = serde_json::to_string(&s.project.layouts[0]).unwrap();
    s.run("layout.update", &json!({"element": legend, "oneRow": true})).unwrap();
    assert!(lists(serde_json::to_value(&s.project).unwrap()));
    let text = serde_json::to_string(&s.project).unwrap();
    let again: Project = serde_json::from_str(&text).unwrap();
    assert_eq!(serde_json::to_string(&again).unwrap(), text);
    let rowed = serde_json::to_string(&s.project.layouts[0]).unwrap();
    // A project as a hand writes it, with no header of its own to carry the capability.
    let mut headerless = serde_json::to_value(&s.project).unwrap();
    headerless.as_object_mut().unwrap().remove("requires");
    let requires = |id: &str, params: Value| {
        let mut p = Project::default();
        p.tasks.push(
            serde_json::from_value(json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": id, "params": params}]})).unwrap(),
        );
        lists(serde_json::to_value(&p).unwrap())
    };
    for (id, params, required) in [
        ("layout.addElement", json!({"kind": "legend", "oneRow": true}), true),
        ("layout.update", json!({"element": 3, "oneRow": true}), true),
        ("layout.update", json!({"element": 3, "oneRow": false}), false),
        ("layout.update", json!({"element": 3, "oneRow": null}), false),
        ("layout.import", json!({"text": rowed}), true),
        ("layout.import", json!({"text": plain}), false),
        ("report.existingTemplate", json!({"text": rowed}), true),
        ("project.openText", json!({"text": headerless.to_string()}), true),
        ("project.openText", json!({"text": serde_json::to_string(&Project::default()).unwrap()}), false),
        ("script.run", json!({"script": format!("layout.update {}", json!({"element": 3, "oneRow": true}))}), true),
    ] {
        assert_eq!(requires(id, params.clone()), required, "{id} {params}");
    }
}

#[test]
fn a_row_wider_than_the_legends_box_is_said() {
    let (mut s, legend) = laid_out();
    // Two short entries, which a box this wide holds in a row whatever the machine's fonts.
    s.run("layout.update", &json!({"element": legend, "w": 250, "h": 60, "exclude": ["Cities", "Countries"]})).unwrap();
    s.notices.clear();
    s.run("layout.update", &json!({"element": legend, "oneRow": true})).unwrap();
    assert!(!s.notices.iter().any(|n| n.text.contains("wider than its box")), "{:?}", s.notices);
    s.run("layout.update", &json!({"element": legend, "w": 12})).unwrap();
    assert!(s.notices.iter().any(|n| n.text.contains("wider than its box")), "{:?}", s.notices);
}

/// A hand-edited file with columns beside one row says on opening that they were repaired; the
/// same legend saved as the commands leave it says nothing.
#[test]
fn opening_a_file_with_columns_beside_one_row_says_so() {
    let (mut s, legend) = laid_out();
    s.run("layout.update", &json!({"element": legend, "oneRow": true})).unwrap();
    let mut saved = serde_json::to_value(&s.project).unwrap();
    let said = |v: &Value| {
        let opened = Session::new(Project::from_json(&v.to_string()).unwrap());
        opened.notices.iter().filter(|n| n.text.contains("columns beside a legend's one row")).count()
    };
    assert_eq!(said(&saved), 0);
    let elements = saved["layouts"][0]["elements"].as_array_mut().unwrap();
    let found = elements.iter_mut().find(|e| e["kind"].get("Legend").is_some()).unwrap();
    found["kind"]["Legend"]["column_breaks"] = json!(["Rivers"]);
    assert_eq!(said(&saved), 1);
}
