//! A layout table's fields, text size and header (#3409).

use super::*;

/// A map layout with a table of Countries; the table's element id.
fn tabled() -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let id = s.run("layout.addElement", &json!({"kind": "table", "layer": "Countries"})).unwrap()["element"].as_u64().unwrap();
    (s, id)
}

/// The stored table `id`, as the project saves it.
fn table(s: &Session, id: u64) -> Value {
    let e = s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == id).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Table"].clone()
}

/// Two field names of Countries, the second before the first.
fn two_fields(s: &Session) -> [String; 2] {
    let ds = &s.map().layer_by_name("Countries").unwrap().dataset;
    [ds.fields[1].name.clone(), ds.fields[0].name.clone()]
}

fn update(s: &mut Session, id: u64, mut params: Value) -> Result<Value, String> {
    params["element"] = json!(id);
    s.run("layout.update", &params)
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
fn a_table_without_the_new_options_saves_none_of_them() {
    let (s, id) = tabled();
    let stored = table(&s, id);
    for key in ["fields", "text_size", "header"] {
        assert!(stored.get(key).is_none(), "{key}: {stored}");
    }
    assert!(serde_json::to_value(&s.project).unwrap().get("requires").is_none());
}

#[test]
fn a_table_added_with_fields_keeps_them_in_the_order_given_by_their_own_names() {
    let (mut s, _) = tabled();
    let [b, a] = two_fields(&s);
    let given = json!([b.to_uppercase(), a.to_lowercase()]);
    let out = s.run("layout.addElement", &json!({"kind": "table", "layer": "Countries", "fields": given})).unwrap();
    assert_eq!(table(&s, out["element"].as_u64().unwrap())["fields"], json!([b, a]));
}

#[test]
fn a_field_the_layer_does_not_have_or_named_twice_is_refused() {
    let (mut s, id) = tabled();
    let [b, _] = two_fields(&s);
    for (fields, said) in
        [(json!([b, "nope"]), "no field 'nope'"), (json!([b, b]), "twice"), (json!([b.to_lowercase(), b.to_uppercase()]), "twice")]
    {
        refused(&mut s, "layout.addElement", json!({"kind": "table", "layer": "Countries", "fields": fields}), said);
        refused(&mut s, "layout.update", json!({"element": id, "fields": fields}), said);
    }
}

#[test]
fn fields_of_the_wrong_type_are_refused() {
    let (mut s, id) = tabled();
    for fields in [json!("NAME"), json!(3), json!(true), json!({}), json!([1]), json!([null])] {
        refused(&mut s, "layout.addElement", json!({"kind": "table", "layer": "Countries", "fields": fields}), "fields is ");
        refused(&mut s, "layout.update", json!({"element": id, "fields": fields}), "fields is ");
    }
}

#[test]
fn an_empty_list_gives_every_field_and_null_leaves_them() {
    let (mut s, id) = tabled();
    for fields in [json!([]), Value::Null] {
        let out = s.run("layout.addElement", &json!({"kind": "table", "layer": "Countries", "fields": fields})).unwrap();
        assert!(table(&s, out["element"].as_u64().unwrap()).get("fields").is_none());
    }
    let [b, _] = two_fields(&s);
    update(&mut s, id, json!({"fields": [b]})).unwrap();
    update(&mut s, id, json!({"fields": null, "rows": 3})).unwrap();
    assert_eq!(table(&s, id)["fields"], json!([b]));
    update(&mut s, id, json!({"fields": []})).unwrap();
    assert!(table(&s, id).get("fields").is_none());
}

#[test]
fn another_layer_drops_the_fields_unless_it_comes_with_its_own() {
    let (mut s, id) = tabled();
    let [b, _] = two_fields(&s);
    let cities = s.map().layer_by_name("Cities").unwrap().dataset.fields[0].name.clone();
    update(&mut s, id, json!({"fields": [b]})).unwrap();
    // The same layer named again keeps them.
    update(&mut s, id, json!({"layer": "countries"})).unwrap();
    assert_eq!(table(&s, id)["fields"], json!([b]));
    update(&mut s, id, json!({"layer": "Cities"})).unwrap();
    assert!(table(&s, id).get("fields").is_none());
    update(&mut s, id, json!({"layer": "Countries", "fields": [b]})).unwrap();
    update(&mut s, id, json!({"layer": "Cities", "fields": [cities]})).unwrap();
    assert_eq!(table(&s, id)["fields"], json!([cities]));
    // Read against the new layer: one only the old layer has is refused.
    refused(&mut s, "layout.update", json!({"element": id, "layer": "Countries", "fields": ["nope"]}), "no field 'nope'");
}

#[test]
fn dropping_the_fields_for_another_layer_is_said() {
    let (mut s, id) = tabled();
    let [b, _] = two_fields(&s);
    let cities = s.map().layer_by_name("Cities").unwrap().dataset.fields[0].name.clone();
    let said = |s: &Session, mark: u64| s.notices_since(mark).iter().any(|n| n.text.contains("shows every field"));
    let counted = format!("Table Frame ({id}) shows every field of Countries: its 1 chosen field(s) were Cities'");
    // Nothing chosen, the same layer, or new fields given: nothing is dropped.
    let mark = s.notice_mark();
    update(&mut s, id, json!({"layer": "Cities"})).unwrap();
    update(&mut s, id, json!({"layer": "Countries", "fields": [b]})).unwrap();
    update(&mut s, id, json!({"layer": "countries"})).unwrap();
    update(&mut s, id, json!({"layer": "Cities", "fields": [cities]})).unwrap();
    assert!(!said(&s, mark));
    update(&mut s, id, json!({"layer": "Countries"})).unwrap();
    assert!(said(&s, mark));
    assert!(
        s.notices_since(mark).iter().any(|n| n.text.contains(&counted)),
        "{:?}",
        s.notices_since(mark).iter().map(|n| &n.text).collect::<Vec<_>>()
    );
}

#[test]
fn a_text_size_is_kept_within_4_to_100_points_and_null_gives_8_back() {
    let (mut s, id) = tabled();
    for size in [4.0, 14.0, 100.0] {
        update(&mut s, id, json!({"textSize": size})).unwrap();
        assert_eq!(table(&s, id)["text_size"], json!(size));
    }
    update(&mut s, id, json!({"textSize": null})).unwrap();
    assert!(table(&s, id).get("text_size").is_none());
    let out = s.run("layout.addElement", &json!({"kind": "table", "layer": "Countries", "textSize": 12})).unwrap();
    assert_eq!(table(&s, out["element"].as_u64().unwrap())["text_size"], json!(12.0));
    for size in [json!(3.9), json!(101), json!(0), json!(-8), json!("big"), json!(true), json!([])] {
        refused(&mut s, "layout.addElement", json!({"kind": "table", "layer": "Countries", "textSize": size}), "textSize is ");
        refused(&mut s, "layout.update", json!({"element": id, "textSize": size}), "textSize is ");
    }
}

#[test]
fn a_header_is_true_or_false() {
    let (mut s, id) = tabled();
    update(&mut s, id, json!({"header": false})).unwrap();
    assert_eq!(table(&s, id)["header"], json!(false));
    update(&mut s, id, json!({"header": null, "rows": 3})).unwrap();
    assert_eq!(table(&s, id)["header"], json!(false));
    update(&mut s, id, json!({"header": true})).unwrap();
    assert!(table(&s, id).get("header").is_none());
    let out = s.run("layout.addElement", &json!({"kind": "table", "layer": "Countries", "header": false})).unwrap();
    assert_eq!(table(&s, out["element"].as_u64().unwrap())["header"], json!(false));
    for header in [json!("no thanks"), json!(2), json!([])] {
        refused(&mut s, "layout.addElement", json!({"kind": "table", "layer": "Countries", "header": header}), "header ");
        refused(&mut s, "layout.update", json!({"element": id, "header": header}), "header ");
    }
}

#[test]
fn only_tables_take_fields_and_a_header() {
    let (mut s, _) = tabled();
    let other = s.run("layout.addElement", &json!({"kind": "legend"})).unwrap()["element"].clone();
    for (key, value) in [("fields", json!(["NAME"])), ("header", json!(false))] {
        let mut add = json!({"kind": "legend"});
        add[key] = value.clone();
        refused(&mut s, "layout.addElement", add, "only tables take");
        let mut change = json!({"element": other});
        change[key] = value;
        refused(&mut s, "layout.update", change, "only tables take");
    }
}

#[test]
fn undo_redo_and_a_reopened_project_keep_the_options() {
    let (mut s, id) = tabled();
    let plain = table(&s, id);
    let [b, a] = two_fields(&s);
    update(&mut s, id, json!({"fields": [b, a], "textSize": 14, "header": false})).unwrap();
    let set = table(&s, id);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(table(&s, id), plain);
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(table(&s, id), set);
    let saved = serde_json::to_value(&s.project).unwrap();
    let requires = saved["requires"].as_array().unwrap();
    assert!(requires.contains(&json!("layout-table-look")), "{requires:?}");
    let reopened = Project::from_json(&saved.to_string()).unwrap();
    assert_eq!(serde_json::to_value(&reopened.layouts).unwrap(), saved["layouts"]);
}
