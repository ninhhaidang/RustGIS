//! A layout colorbar's label size and decimals (#3437).

use super::*;

/// A map layout with a colorbar; the colorbar's element id.
fn barred() -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let id = s.run("layout.addElement", &json!({"kind": "colorbar"})).unwrap()["element"].as_u64().unwrap();
    (s, id)
}

/// The stored colorbar `id`, as the project saves it.
fn bar(s: &Session, id: u64) -> Value {
    let e = s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == id).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Colorbar"].clone()
}

fn update(s: &mut Session, id: u64, mut params: Value) -> Result<Value, String> {
    params["element"] = json!(id);
    s.run("layout.update", &params)
}

/// Whether the project, as saved, requires the colorbar's capability (an open layout requires
/// one of its own).
fn requires_labels(s: &Session) -> bool {
    let saved = serde_json::to_value(&s.project).unwrap();
    saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-colorbar-labels")))
}

/// Runs `command` and expects it refused naming `said`, with nothing changed and no undo step.
fn refused(s: &mut Session, command: &str, params: Value, said: &str) {
    let before = serde_json::to_value(&s.project).unwrap();
    let undo = s.undo_label();
    let err = s.run(command, &params).expect_err(&params.to_string());
    assert!(err.contains(said), "{params}: {err}");
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{params}");
    assert_eq!(s.undo_label(), undo, "{params}");
}

#[test]
fn a_colorbar_without_the_new_options_saves_none_of_them() {
    let (mut s, id) = barred();
    s.run("layout.addElement", &json!({"kind": "colorbar", "textSize": 8, "decimals": "auto"})).unwrap();
    s.run("layout.addElement", &json!({"kind": "colorbar", "textSize": null, "decimals": null})).unwrap();
    for e in &s.project.layouts[0].elements {
        let stored = serde_json::to_value(&e.kind).unwrap();
        for key in ["text_size", "decimals"] {
            assert!(stored["Colorbar"].get(key).is_none(), "{key}: {stored}");
        }
    }
    assert!(bar(&s, id).get("ticks").is_some());
    assert!(!requires_labels(&s));
}

#[test]
fn a_text_size_is_kept_within_4_to_100_points_and_null_gives_8_back() {
    let (mut s, id) = barred();
    for size in [4.0, 14.0, 100.0] {
        update(&mut s, id, json!({"textSize": size})).unwrap();
        assert_eq!(bar(&s, id)["text_size"], json!(size));
    }
    update(&mut s, id, json!({"textSize": null})).unwrap();
    assert!(bar(&s, id).get("text_size").is_none());
    let out = s.run("layout.addElement", &json!({"kind": "colorbar", "textSize": 12})).unwrap();
    assert_eq!(bar(&s, out["element"].as_u64().unwrap())["text_size"], json!(12.0));
    for size in [json!(3.9), json!(101), json!(0), json!(-8), json!("big"), json!(true), json!([])] {
        refused(&mut s, "layout.addElement", json!({"kind": "colorbar", "textSize": size}), "textSize is ");
        refused(&mut s, "layout.update", json!({"element": id, "textSize": size}), "textSize is ");
    }
}

#[test]
fn decimals_are_auto_or_0_to_6_and_null_leaves_them() {
    let (mut s, id) = barred();
    for (given, kept) in [(json!(0), 0), (json!(2), 2), (json!("6"), 6), (json!(1.0), 1)] {
        update(&mut s, id, json!({"decimals": given})).unwrap();
        assert_eq!(bar(&s, id)["decimals"], json!(kept), "{given}");
    }
    update(&mut s, id, json!({"decimals": null, "ticks": 3})).unwrap();
    assert_eq!(bar(&s, id)["decimals"], json!(1));
    update(&mut s, id, json!({"decimals": " Auto "})).unwrap();
    assert!(bar(&s, id).get("decimals").is_none());
    let out = s.run("layout.addElement", &json!({"kind": "colorbar", "decimals": 3})).unwrap();
    assert_eq!(bar(&s, out["element"].as_u64().unwrap())["decimals"], json!(3));
    for bad in [json!(7), json!(-1), json!(1.5), json!("x"), json!(true), json!({})] {
        let said = "decimals is \"auto\" or a whole number from 0 to 6";
        refused(&mut s, "layout.addElement", json!({"kind": "colorbar", "decimals": bad}), said);
        refused(&mut s, "layout.update", json!({"element": id, "decimals": bad}), said);
    }
}

#[test]
fn a_file_s_text_size_and_decimals_are_brought_into_range() {
    let (mut s, id) = barred();
    update(&mut s, id, json!({"textSize": 12, "decimals": 2})).unwrap();
    let saved = serde_json::to_value(&s.project).unwrap();
    for (size, decimals, kept_size, kept_decimals) in [
        (json!(1000.0), json!(40), Some(100.0), Some(6)),
        (json!(1.0), json!(-3), Some(4.0), None),
        (json!(12.0), json!("lots"), Some(12.0), None),
        (json!(8.0), json!("auto"), None, None),
    ] {
        let mut document = saved.clone();
        for e in document["layouts"][0]["elements"].as_array_mut().unwrap() {
            if let Some(bar) = e["kind"].get_mut("Colorbar") {
                bar["text_size"] = size.clone();
                bar["decimals"] = decimals.clone();
            }
        }
        let read = Project::from_json(&document.to_string()).unwrap();
        s.project = read;
        assert_eq!(bar(&s, id).get("text_size").and_then(Value::as_f64), kept_size, "{size}");
        assert_eq!(bar(&s, id).get("decimals").and_then(Value::as_u64), kept_decimals, "{decimals}");
    }
}

#[test]
fn undo_redo_duplicate_and_a_reopened_project_keep_the_options() {
    let (mut s, id) = barred();
    let plain = bar(&s, id);
    update(&mut s, id, json!({"textSize": 14, "decimals": 2})).unwrap();
    let set = bar(&s, id);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(bar(&s, id), plain);
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(bar(&s, id), set);
    let copy = s.run("layout.duplicateElement", &json!({"element": id})).unwrap()["element"].as_u64().unwrap();
    assert_eq!(bar(&s, copy), set);
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(requires_labels(&s), "{saved}");
    let reopened = Project::from_json(&saved.to_string()).unwrap();
    assert_eq!(serde_json::to_value(&reopened.layouts).unwrap(), saved["layouts"]);
    for id in [id, copy] {
        update(&mut s, id, json!({"textSize": null, "decimals": "auto"})).unwrap();
    }
    assert!(!requires_labels(&s));
}

#[test]
fn a_chart_still_takes_its_options_and_other_elements_take_neither() {
    let (mut s, _) = barred();
    let rect = s.run("layout.addElement", &json!({"kind": "rectangle"})).unwrap()["element"].clone();
    refused(&mut s, "layout.addElement", json!({"kind": "rectangle", "decimals": 2}), "only charts take");
    refused(&mut s, "layout.update", json!({"element": rect, "decimals": 2}), "only charts take");
    refused(&mut s, "layout.addElement", json!({"kind": "rectangle", "textSize": 12}), "colorbars take textSize");
    refused(&mut s, "layout.update", json!({"element": rect, "textSize": 12}), "colorbars take textSize");
}
