//! The classes a legend leaves out though the map draws them (#3735).

use super::*;

/// A layout whose legend lists Countries by continent and Rivers in one symbol.
fn laid_out() -> (Session, u64) {
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id.into();
    (s, legend)
}

/// The legend's saved hidden classes.
fn hidden(s: &Session, legend: u64) -> Value {
    let e = s.project.layouts[0].element(legend as u32).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Legend"]["hidden_classes"].clone()
}

fn hide(s: &mut Session, legend: u64, given: Value) {
    s.run("layout.update", &json!({"element": legend, "hiddenClasses": given})).unwrap();
}

#[test]
fn a_class_is_left_out_of_one_legend_alone_and_listed_again() {
    let (mut s, legend) = laid_out();
    let layer = serde_json::to_value(&s.map().layers).unwrap();
    let depth = s.undo_depth();
    hide(&mut s, legend, json!({" countries ": ["Africa", "<all other values>", "Africa"]}));
    // Kept under the layer's name as the map spells it; the layer draws all its classes still.
    assert_eq!(hidden(&s, legend), json!({"Countries": ["<all other values>", "Africa"]}));
    assert_eq!(serde_json::to_value(&s.map().layers).unwrap(), layer);
    assert_eq!(s.undo_depth(), depth + 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(hidden(&s, legend), Value::Null);
    // A legend can be added with them.
    s.run("layout.addElement", &json!({"kind": "legend", "hiddenClasses": {"Countries": ["Asia"]}})).unwrap();
    let added = s.project.layouts[0].elements.last().unwrap().id.into();
    assert_eq!(hidden(&s, added), json!({"Countries": ["Asia"]}));
    // A layer's list replaces the one it had.
    hide(&mut s, legend, json!({"Countries": ["Africa", "Asia"]}));
    hide(&mut s, legend, json!({"Countries": ["Europe"]}));
    assert_eq!(hidden(&s, legend), json!({"Countries": ["Europe"]}));
    // A class the layer no longer lists stays hidden while it is sent back, and can be listed again.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "name"})).unwrap();
    hide(&mut s, legend, json!({"Countries": ["Europe", "France"]}));
    assert_eq!(hidden(&s, legend), json!({"Countries": ["Europe", "France"]}));
    let err = s.run("layout.update", &json!({"element": legend, "hiddenClasses": {"Countries": ["Asia"]}})).unwrap_err();
    assert!(err.to_string().contains("'Countries' lists no class 'Asia'"), "{err}");
    for all in [json!({"Countries": null}), json!({"Countries": []}), json!({})] {
        hide(&mut s, legend, all.clone());
        assert_eq!(hidden(&s, legend), Value::Null, "{all}");
        hide(&mut s, legend, json!({"Countries": ["France"]}));
    }
    // `null` leaves them as they are.
    hide(&mut s, legend, Value::Null);
    assert_eq!(hidden(&s, legend), json!({"Countries": ["France"]}));
}

#[test]
fn a_class_the_legend_cannot_find_is_refused_and_changes_nothing() {
    let (mut s, legend) = laid_out();
    for (given, said) in [
        (json!({"Roads": ["a"]}), "no layer 'Roads'"),
        (json!({"Countries": ["africa"]}), "'Countries' lists no class 'africa' (it lists: "),
        (json!({"Rivers": ["a"]}), "'Rivers' has no classes to leave out; give its name in exclude"),
        (json!({"Countries": [3]}), "hiddenClasses is "),
        (json!(["Countries"]), "hiddenClasses is "),
        (json!({"Countries": ["Africa"], "countries": ["Asia"]}), "names layer 'Countries' twice"),
    ] {
        let before = serde_json::to_value(&s.project).unwrap();
        let undo = s.undo_label();
        for (command, p) in [
            ("layout.update", json!({"element": legend, "title": "Changed", "hiddenClasses": given})),
            ("layout.addElement", json!({"kind": "legend", "hiddenClasses": given})),
        ] {
            let err = s.run(command, &p).expect_err(&p.to_string()).to_string();
            assert!(err.contains(said), "{p}: {err}");
            assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{p}");
            assert_eq!(s.undo_label(), undo, "{p}");
        }
    }
    let frame = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap().id;
    for (command, p) in [
        ("layout.update", json!({"element": frame, "hiddenClasses": {"Countries": ["Africa"]}})),
        ("layout.addElement", json!({"kind": "text", "text": "t", "hiddenClasses": {"Countries": ["Africa"]}})),
    ] {
        let err = s.run(command, &p).expect_err(&p.to_string()).to_string();
        assert!(err.contains("only legends take hiddenClasses"), "{p}: {err}");
    }
    // An element that isn't there is said as such, with either list (`update_element` looks it up
    // before any of its keys).
    for key in ["hiddenClasses", "classLabels"] {
        let p = json!({"element": 999, key: if key == "hiddenClasses" { json!({"Countries": ["Africa"]}) } else { json!({"Countries": {"Africa": "a"}}) }});
        let err = s.run("layout.update", &p).expect_err(&p.to_string()).to_string();
        assert!(err.contains("no element 999"), "{p}: {err}");
    }
}

#[test]
fn hidden_classes_follow_a_renamed_or_removed_layer_and_a_shared_name_is_said() {
    let dropped = |s: &Session| s.notices.iter().any(|n| n.loss == Some(rustgis_data::loss::LossCode::DroppedLegendSetting));
    let (mut s, legend) = laid_out();
    hide(&mut s, legend, json!({"Countries": ["Africa"]}));
    s.notices.clear();
    s.run("layer.rename", &json!({"layer": "Countries", "name": "Nations"})).unwrap();
    assert_eq!(hidden(&s, legend), json!({"Nations": ["Africa"]}));
    s.run("layer.remove", &json!({"layer": "Nations"})).unwrap();
    assert_eq!(hidden(&s, legend), Value::Null);
    // Following a rename or a removal loses nothing, and says no loss.
    assert!(!dropped(&s), "{:?}", s.notices);
    // Nor does a rename onto a shared name when the legend hides none of the layer's classes.
    let (mut s, _) = laid_out();
    s.notices.clear();
    s.run("layer.rename", &json!({"layer": "Countries", "name": "Rivers"})).unwrap();
    assert!(!dropped(&s), "{:?}", s.notices);
    // Onto a name another layer bears: they go, said.
    let (mut s, legend) = laid_out();
    hide(&mut s, legend, json!({"Countries": ["Africa"]}));
    s.notices.clear();
    s.run("layer.rename", &json!({"layer": "Countries", "name": "Rivers"})).unwrap();
    assert_eq!(hidden(&s, legend), Value::Null);
    let said = "'Countries', renamed 'Rivers', lost its hidden classes in 1 legend(s)";
    assert!(
        s.notices.iter().any(|n| n.text.contains(said) && n.loss == Some(rustgis_data::loss::LossCode::DroppedLegendSetting)
            // A template the interface translates, the names kept as they are.
            && matches!(&n.localized, Some(crate::notice_text::NoticeText::Format { key, .. }) if key.contains("renamed '{new}'"))),
        "{:?}",
        s.notices
    );
}

#[test]
fn hidden_classes_require_their_capability_saved_and_in_commands() {
    let (mut s, legend) = laid_out();
    let requires = |p: &Project| {
        serde_json::to_value(p).unwrap()["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-legend-hidden-classes")))
    };
    assert!(!requires(&s.project));
    hide(&mut s, legend, json!({"Countries": ["Africa"]}));
    assert!(requires(&s.project));
    let layout = serde_json::to_string(&s.project.layouts[0]).unwrap();
    let step = |id: &str, params: Value| {
        let mut p = Project::default();
        p.tasks.push(
            serde_json::from_value(json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": id, "params": params}]})).unwrap(),
        );
        requires(&p)
    };
    let given = json!({"Countries": ["Africa"]});
    let emptied = layout.replace(r#""hidden_classes":{"Countries":["Africa"]}"#, r#""hidden_classes":{"Countries":[]}"#);
    assert_ne!(emptied, layout);
    for (id, params, required) in [
        ("layout.addElement", json!({"kind": "legend", "hiddenClasses": given}), true),
        ("layout.update", json!({"element": 3, "hiddenClasses": given}), true),
        ("layout.update", json!({"element": 3, "hiddenClasses": {"Countries": []}}), false),
        ("layout.update", json!({"element": 3, "hiddenClasses": {}}), false),
        ("layout.update", json!({"element": 3, "hiddenClasses": null}), false),
        ("layout.import", json!({"text": layout}), true),
        ("layout.import", json!({"text": emptied}), false),
        ("script.run", json!({"script": format!("layout.update {}", json!({"element": 3, "hiddenClasses": given}))}), true),
    ] {
        assert_eq!(step(id, params.clone()), required, "{id} {params}");
    }
}
