//! A legend's own order for its layers (#3279).

use super::*;

/// A world layout and its legend.
fn laid_out() -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id.into();
    (s, legend)
}

/// The legend's saved settings.
fn saved(s: &Session, legend: u64) -> Value {
    let e = s.project.layouts[0].element(legend as u32).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Legend"].clone()
}

fn order(s: &Session, legend: u64) -> Value {
    saved(s, legend)["layer_order"].clone()
}

fn give(s: &mut Session, legend: u64, given: Value) {
    s.run("layout.update", &json!({"element": legend, "layerOrder": given})).unwrap();
}

#[test]
fn a_legend_is_ordered_in_one_undo_step_and_its_map_is_not() {
    let (mut s, legend) = laid_out();
    assert_eq!(order(&s, legend), Value::Null);
    let layers = serde_json::to_value(&s.map().layers).unwrap();
    let depth = s.undo_depth();
    // Kept as the map spells each, once.
    give(&mut s, legend, json!([" rivers ", "COUNTRIES", "Rivers"]));
    assert_eq!(order(&s, legend), json!(["Rivers", "Countries"]));
    assert_eq!(serde_json::to_value(&s.map().layers).unwrap(), layers);
    assert_eq!(s.undo_depth(), depth + 1);
    // `null` leaves it as it is; an empty list returns to the map's order.
    give(&mut s, legend, Value::Null);
    assert_eq!(order(&s, legend), json!(["Rivers", "Countries"]));
    give(&mut s, legend, json!([]));
    assert_eq!(order(&s, legend), Value::Null);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(order(&s, legend), json!(["Rivers", "Countries"]));
}

#[test]
fn a_legend_is_added_with_an_order() {
    let (mut s, _) = laid_out();
    s.run("layout.addElement", &json!({"kind": "legend", "layerOrder": ["Rivers"]})).unwrap();
    let added = s.project.layouts[0].elements.last().unwrap().id.into();
    assert_eq!(order(&s, added), json!(["Rivers"]));
}

#[test]
fn an_order_a_legend_cannot_take_is_refused_and_changes_nothing() {
    let (mut s, legend) = laid_out();
    let frame = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap().id;
    let many = vec!["Rivers"; rustgis_map::layout::MAX_LEGEND_EXCLUDED + 1];
    for (command, p, said) in [
        ("layout.update", json!({"element": legend, "layerOrder": "Rivers"}), "layerOrder is a list of layer names"),
        ("layout.update", json!({"element": legend, "layerOrder": [3]}), "layerOrder is a list of layer names"),
        ("layout.update", json!({"element": legend, "layerOrder": ["Roads"]}), "no layer 'Roads'"),
        ("layout.update", json!({"element": legend, "layerOrder": many}), "a legend orders at most 1000 layers"),
        ("layout.addElement", json!({"kind": "legend", "layerOrder": ["Roads"]}), "no layer 'Roads'"),
        ("layout.update", json!({"element": frame, "layerOrder": ["Rivers"]}), "only legends take layerOrder"),
        ("layout.addElement", json!({"kind": "northArrow", "layerOrder": []}), "only legends take layerOrder"),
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
fn an_order_follows_a_renamed_or_removed_layer() {
    let (mut s, legend) = laid_out();
    give(&mut s, legend, json!(["Rivers", "Countries"]));
    s.run("layer.rename", &json!({"layer": "Countries", "name": "Nations"})).unwrap();
    assert_eq!(order(&s, legend), json!(["Rivers", "Nations"]));
    // Onto a name another layer bears: one entry, where the first of the two was.
    s.run("layer.rename", &json!({"layer": "Nations", "name": "Rivers"})).unwrap();
    assert_eq!(order(&s, legend), json!(["Rivers"]));
    // The name stays while a layer still bears it, and goes with the last.
    s.run("layer.remove", &json!({"layer": "Rivers"})).unwrap();
    assert_eq!(order(&s, legend), json!(["Rivers"]));
    s.run("layer.remove", &json!({"layer": "Rivers"})).unwrap();
    assert_eq!(order(&s, legend), Value::Null);
}

#[test]
fn an_order_requires_its_capability_wherever_it_is_saved() {
    let (mut s, legend) = laid_out();
    let lists = |v: Value| v["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-legend-order")));
    assert!(!lists(serde_json::to_value(&s.project).unwrap()));
    let plain = serde_json::to_string(&s.project.layouts[0]).unwrap();
    give(&mut s, legend, json!(["Rivers"]));
    assert!(lists(serde_json::to_value(&s.project).unwrap()));
    let text = serde_json::to_string(&s.project).unwrap();
    let again: Project = serde_json::from_str(&text).unwrap();
    assert_eq!(serde_json::to_string(&again).unwrap(), text);
    let ordered = serde_json::to_string(&s.project.layouts[0]).unwrap();
    let requires = |id: &str, params: Value| {
        let mut p = Project::default();
        p.tasks.push(
            serde_json::from_value(json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": id, "params": params}]})).unwrap(),
        );
        lists(serde_json::to_value(&p).unwrap())
    };
    for (id, params, required) in [
        ("layout.addElement", json!({"kind": "legend", "layerOrder": ["Rivers"]}), true),
        ("layout.update", json!({"element": 3, "layerOrder": ["Rivers"]}), true),
        ("layout.update", json!({"element": 3, "layerOrder": []}), false),
        ("layout.update", json!({"element": 3, "layerOrder": null}), false),
        ("layout.import", json!({"text": ordered}), true),
        ("layout.import", json!({"text": plain}), false),
        ("report.existingTemplate", json!({"text": ordered}), true),
        ("script.run", json!({"script": format!("layout.update {}", json!({"element": 3, "layerOrder": ["Rivers"]}))}), true),
    ] {
        assert_eq!(requires(id, params.clone()), required, "{id} {params}");
    }
}

/// The layers an order names are inputs of the command that gives it, adding a legend or updating
/// one, as those a legend leaves out are: what an approval binds.
#[test]
fn the_layers_an_order_names_are_the_commands_inputs() {
    let (s, legend) = laid_out();
    let named = |s: &Session, n: &str| (s.map().instance_id(), s.map().layer_by_name(n).unwrap().id);
    for (id, p) in [
        ("layout.addElement", json!({"kind": "legend", "layerOrder": ["Rivers"]})),
        ("layout.update", json!({"element": legend, "layerOrder": ["Rivers"]})),
    ] {
        let spec = crate::cmd::all().into_iter().find(|c| c.id == id).unwrap();
        let inputs = spec.inputs.unwrap()(&crate::cmd::InputSource::input_context(&s), &p).unwrap();
        assert!(inputs.layers.contains(&named(&s, "Rivers")), "{id}: {:?}", inputs.layers);
    }
}

#[test]
fn an_order_that_overflows_a_fitted_legend_is_checked_again() {
    let (mut s, legend) = laid_out();
    s.run("layout.update", &json!({"element": legend, "w": 5, "h": 90, "fit": "adjustSize"})).unwrap();
    s.notices.clear();
    give(&mut s, legend, json!(["Rivers"]));
    assert!(s.notices.iter().any(|n| n.text.contains("even with its text shrunk to 4 points")), "{:?}", s.notices);
}
