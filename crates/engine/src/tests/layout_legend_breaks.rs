//! The layers a legend starts its columns at (#3445).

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

fn breaks(s: &Session, legend: u64) -> Value {
    saved(s, legend)["column_breaks"].clone()
}

fn give(s: &mut Session, legend: u64, given: Value) {
    s.run("layout.update", &json!({"element": legend, "columnBreaks": given})).unwrap();
}

const SET_BY_BREAKS: &str = "columnBreaks sets the legend's columns";

#[test]
fn a_legend_takes_column_breaks_in_one_undo_step() {
    let (mut s, legend) = laid_out();
    assert_eq!(breaks(&s, legend), Value::Null);
    let depth = s.undo_depth();
    // Kept as the map spells each, once.
    give(&mut s, legend, json!([" rivers ", "COUNTRIES", "Rivers"]));
    assert_eq!(breaks(&s, legend), json!(["Rivers", "Countries"]));
    assert_eq!(s.undo_depth(), depth + 1);
    // `null` leaves them as they are; an empty list takes them off.
    give(&mut s, legend, Value::Null);
    assert_eq!(breaks(&s, legend), json!(["Rivers", "Countries"]));
    give(&mut s, legend, json!([]));
    assert_eq!(breaks(&s, legend), Value::Null);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(breaks(&s, legend), json!(["Rivers", "Countries"]));
}

#[test]
fn a_legend_is_added_with_column_breaks() {
    let (mut s, _) = laid_out();
    s.run("layout.addElement", &json!({"kind": "legend", "columnBreaks": ["Rivers"], "columns": 1, "fit": "adjustSize"})).unwrap();
    let added = s.project.layouts[0].elements.last().unwrap().id.into();
    assert_eq!(breaks(&s, added), json!(["Rivers"]));
}

#[test]
fn column_breaks_a_legend_cannot_take_are_refused_and_change_nothing() {
    let (mut s, legend) = laid_out();
    let frame = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap().id;
    // Six layers of the map, one more than its columns have room to start.
    let six: Vec<String> = (0..6).map(|i| format!("L{i}")).collect();
    for name in &six {
        s.map_mut().add_dataset(rustgis_data::Dataset::new(name, rustgis_data::GeometryType::Point, Vec::new()));
    }
    let many = vec!["Rivers"; rustgis_map::layout::MAX_LEGEND_EXCLUDED + 1];
    for (command, p, said) in [
        ("layout.update", json!({"element": legend, "columnBreaks": "Rivers"}), "columnBreaks is a list of layer names"),
        ("layout.update", json!({"element": legend, "columnBreaks": [3]}), "columnBreaks is a list of layer names"),
        ("layout.update", json!({"element": legend, "columnBreaks": ["Roads"]}), "no layer 'Roads'"),
        ("layout.update", json!({"element": legend, "columnBreaks": six}), "a legend has at most 6 columns"),
        ("layout.update", json!({"element": legend, "columnBreaks": many}), "a legend starts columns for at most 1000 layers"),
        ("layout.update", json!({"element": legend, "columnBreaks": ["Rivers"], "columns": 2}), SET_BY_BREAKS),
        ("layout.update", json!({"element": legend, "columnBreaks": ["Rivers"], "fit": "adjustColumns"}), SET_BY_BREAKS),
        ("layout.update", json!({"element": legend, "columnBreaks": ["Rivers"], "fit": "adjustColumnsAndSize"}), SET_BY_BREAKS),
        ("layout.addElement", json!({"kind": "legend", "columnBreaks": ["Rivers"], "columns": 3}), SET_BY_BREAKS),
        ("layout.addElement", json!({"kind": "legend", "columnBreaks": ["Roads"]}), "no layer 'Roads'"),
        ("layout.update", json!({"element": frame, "columnBreaks": ["Rivers"]}), "only legends take columnBreaks"),
        ("layout.addElement", json!({"kind": "northArrow", "columnBreaks": []}), "only legends take columnBreaks"),
    ] {
        let before = serde_json::to_value(&s.project).unwrap();
        let undo = s.undo_label();
        let err = s.run(command, &p).expect_err(&p.to_string()).to_string();
        assert!(err.contains(said), "{p}: {err}");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{p}");
        assert_eq!(s.undo_label(), undo, "{p}");
    }
    give(&mut s, legend, json!(six[..5]));
}

#[test]
fn a_legend_with_column_breaks_refuses_other_columns_until_they_are_taken_off() {
    let (mut s, legend) = laid_out();
    give(&mut s, legend, json!(["Rivers"]));
    for p in [
        json!({"element": legend, "columns": 2}),
        json!({"element": legend, "fit": "adjustColumns"}),
        json!({"element": legend, "fit": "adjustColumnsAndSize"}),
    ] {
        let err = s.run("layout.update", &p).expect_err(&p.to_string()).to_string();
        assert!(err.contains(SET_BY_BREAKS), "{p}: {err}");
    }
    // One column, a fit that adds none and anything else are taken.
    s.run("layout.update", &json!({"element": legend, "columns": 1, "fit": "adjustSize", "title": "Key"})).unwrap();
    // The same call takes the breaks off and sets columns.
    s.run("layout.update", &json!({"element": legend, "columnBreaks": [], "columns": 3, "fit": "adjustColumns"})).unwrap();
    // Breaks given to a legend in columns of its own name what the call must change with them.
    let err = s.run("layout.update", &json!({"element": legend, "columnBreaks": ["Rivers"]})).unwrap_err().to_string();
    assert!(err.contains(SET_BY_BREAKS), "{err}");
    s.run("layout.update", &json!({"element": legend, "columnBreaks": ["Rivers"], "columns": 1, "fit": "manual"})).unwrap();
    assert_eq!(breaks(&s, legend), json!(["Rivers"]));
}

#[test]
fn column_breaks_follow_a_renamed_or_removed_layer() {
    let (mut s, legend) = laid_out();
    give(&mut s, legend, json!(["Rivers", "Countries"]));
    s.run("layer.rename", &json!({"layer": "Countries", "name": "Nations"})).unwrap();
    assert_eq!(breaks(&s, legend), json!(["Rivers", "Nations"]));
    s.run("layer.remove", &json!({"layer": "Nations"})).unwrap();
    assert_eq!(breaks(&s, legend), json!(["Rivers"]));
}

#[test]
fn column_breaks_require_their_capability_wherever_they_are_saved() {
    let (mut s, legend) = laid_out();
    let lists = |v: Value| v["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-legend-column-breaks")));
    assert!(!lists(serde_json::to_value(&s.project).unwrap()));
    let plain = serde_json::to_string(&s.project.layouts[0]).unwrap();
    give(&mut s, legend, json!(["Rivers"]));
    assert!(lists(serde_json::to_value(&s.project).unwrap()));
    let text = serde_json::to_string(&s.project).unwrap();
    let again: Project = serde_json::from_str(&text).unwrap();
    assert_eq!(serde_json::to_string(&again).unwrap(), text);
    let broken = serde_json::to_string(&s.project.layouts[0]).unwrap();
    let requires = |id: &str, params: Value| {
        let mut p = Project::default();
        p.tasks.push(
            serde_json::from_value(json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": id, "params": params}]})).unwrap(),
        );
        lists(serde_json::to_value(&p).unwrap())
    };
    for (id, params, required) in [
        ("layout.addElement", json!({"kind": "legend", "columnBreaks": ["Rivers"]}), true),
        ("layout.update", json!({"element": 3, "columnBreaks": ["Rivers"]}), true),
        ("layout.update", json!({"element": 3, "columnBreaks": []}), false),
        ("layout.update", json!({"element": 3, "columnBreaks": null}), false),
        ("layout.import", json!({"text": broken}), true),
        ("layout.import", json!({"text": plain}), false),
        ("report.existingTemplate", json!({"text": broken}), true),
        ("script.run", json!({"script": format!("layout.update {}", json!({"element": 3, "columnBreaks": ["Rivers"]}))}), true),
    ] {
        assert_eq!(requires(id, params.clone()), required, "{id} {params}");
    }
}

/// The layers the breaks name are inputs of the command that gives them: what an approval binds.
#[test]
fn the_layers_column_breaks_name_are_the_commands_inputs() {
    let (s, legend) = laid_out();
    let named = |s: &Session, n: &str| (s.map().instance_id(), s.map().layer_by_name(n).unwrap().id);
    for (id, p) in [
        ("layout.addElement", json!({"kind": "legend", "columnBreaks": ["Rivers"]})),
        ("layout.update", json!({"element": legend, "columnBreaks": ["Rivers"]})),
    ] {
        let spec = crate::cmd::all().into_iter().find(|c| c.id == id).unwrap();
        let inputs = spec.inputs.unwrap()(&crate::cmd::InputSource::input_context(&s), &p).unwrap();
        assert!(inputs.layers.contains(&named(&s, "Rivers")), "{id}: {:?}", inputs.layers);
    }
}

#[test]
fn column_breaks_that_leave_rows_out_are_said() {
    let (mut s, legend) = laid_out();
    s.run("layout.update", &json!({"element": legend, "w": 90, "h": 90})).unwrap();
    s.notices.clear();
    s.run("layout.update", &json!({"element": legend, "columnBreaks": ["Countries"], "h": 8})).unwrap();
    assert!(s.notices.iter().any(|n| n.text.contains("its last rows are left out")), "{:?}", s.notices);
}
