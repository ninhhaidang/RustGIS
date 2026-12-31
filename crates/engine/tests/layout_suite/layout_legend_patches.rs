//! A legend's own patches for a layer or class (#3735).

use super::*;

/// A layout whose legend lists Countries by continent, Rivers in one symbol and the cities.
fn laid_out() -> (Session, u64) {
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id.into();
    (s, legend)
}

/// The legend's saved patches.
fn patches(s: &Session, legend: u64) -> Value {
    let e = s.project.layouts[0].element(legend as u32).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Legend"]["patches"].clone()
}

fn patch(s: &mut Session, legend: u64, given: Value) {
    s.run("layout.update", &json!({"element": legend, "patches": given})).unwrap();
}

/// A colour as a file saves it.
fn rgba(hex: &str) -> Value {
    serde_json::to_value(rustgis_map::Rgba::from_hex(hex).unwrap()).unwrap()
}

#[test]
fn a_layer_or_class_gets_a_patch_of_its_own_and_its_symbol_again() {
    let (mut s, legend) = laid_out();
    let layers = serde_json::to_value(&s.map().layers).unwrap();
    let depth = s.undo_depth();
    patch(&mut s, legend, json!({" rivers ": {"fill": "#8C8C8C", "outline": "#FFFFFF", "width": 2}}));
    // Kept under the layer's name as the map spells it; the map keeps its symbols.
    assert_eq!(patches(&s, legend), json!({"Rivers": {"layer": {"fill": rgba("#8C8C8C"), "outline": rgba("#FFFFFF"), "width": 2.0}}}));
    assert_eq!(serde_json::to_value(&s.map().layers).unwrap(), layers);
    assert_eq!(s.undo_depth(), depth + 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(patches(&s, legend), Value::Null);
    // A class's, by the label the layer shows for it, class by class.
    patch(&mut s, legend, json!({"Countries": {"Africa": {"fill": "#112233"}}}));
    patch(&mut s, legend, json!({"Countries": {"Asia": {"shape": "line"}}}));
    assert_eq!(patches(&s, legend), json!({"Countries": {"classes": {"Africa": {"fill": rgba("#112233")}, "Asia": {"shape": "line"}}}}));
    // A class's patch replaces its own; its null gives back its symbol.
    patch(&mut s, legend, json!({"Countries": {"Africa": {"outline": "#445566"}, "Asia": null}}));
    assert_eq!(patches(&s, legend), json!({"Countries": {"classes": {"Africa": {"outline": rgba("#445566")}}}}));
    // A legend can be added with them.
    s.run("layout.addElement", &json!({"kind": "legend", "patches": {"Rivers": {"shape": "box"}}})).unwrap();
    let added = s.project.layouts[0].elements.last().unwrap().id.into();
    assert_eq!(patches(&s, added), json!({"Rivers": {"layer": {"shape": "box"}}}));
    // A class's patch or null on a layer of one patch keeps the others in it, each its own now.
    patch(&mut s, legend, json!({"Countries": {"fill": "#010203"}}));
    patch(&mut s, legend, json!({"Countries": {"Africa": {"fill": "#112233"}, "Asia": null}}));
    let now = patches(&s, legend);
    assert_eq!(now["Countries"]["classes"]["Africa"], json!({"fill": rgba("#112233")}));
    assert_eq!(now["Countries"]["classes"]["Europe"], json!({"fill": rgba("#010203")}));
    assert_eq!(now["Countries"]["classes"].get("Asia"), None);
    // A class's patch over a layer's keeps the keys it doesn't give.
    patch(&mut s, legend, json!({"Countries": {"outline": "#FFFFFF", "width": 2}}));
    patch(&mut s, legend, json!({"Countries": {"Africa": {"fill": "#112233"}}}));
    let now = patches(&s, legend);
    assert_eq!(now["Countries"]["classes"]["Africa"], json!({"fill": rgba("#112233"), "outline": rgba("#FFFFFF"), "width": 2.0}));
    assert_eq!(now["Countries"]["classes"]["Europe"], json!({"outline": rgba("#FFFFFF"), "width": 2.0}));
    // A class's `{}` takes away its own alone.
    patch(&mut s, legend, json!({"Countries": {"Europe": {}}}));
    let now = patches(&s, legend);
    assert_eq!(now["Countries"]["classes"].get("Europe"), None);
    assert_eq!(now["Countries"]["classes"]["Asia"], json!({"outline": rgba("#FFFFFF"), "width": 2.0}));
    // A layer's null or {}, a patch that changes nothing, and {} for all give back the symbols.
    for all in [json!({"Countries": null}), json!({"Countries": {}}), json!({"Countries": {"fill": null}}), json!({})] {
        patch(&mut s, legend, all.clone());
        assert_eq!(patches(&s, legend), Value::Null, "{all}");
        patch(&mut s, legend, json!({"Countries": {"Africa": {"fill": "#112233"}}}));
    }
    // `null` leaves them as they are.
    patch(&mut s, legend, Value::Null);
    assert_eq!(patches(&s, legend), json!({"Countries": {"classes": {"Africa": {"fill": rgba("#112233")}}}}));
    // A class the layer no longer lists keeps its patch while it is sent back.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "name"})).unwrap();
    patch(&mut s, legend, json!({"Countries": {"Africa": {"fill": "#223344"}}}));
    assert_eq!(patches(&s, legend), json!({"Countries": {"classes": {"Africa": {"fill": rgba("#223344")}}}}));
}

#[test]
fn a_patch_the_legend_cannot_give_is_refused_and_changes_nothing() {
    let (mut s, legend) = laid_out();
    let point = s.map().layers.iter().find(|l| l.geometry_type() == rustgis_data::GeometryType::Point).unwrap().name.clone();
    for (given, said) in [
        (json!({"Roads": {"fill": "#000000"}}), "no layer 'Roads'".to_string()),
        (json!({"Countries": {"africa": {"fill": "#000000"}}}), "'Countries' lists no class 'africa' (it lists: ".into()),
        (json!({"Rivers": {"a": {"fill": "#000000"}}}), "'Rivers' has no classes; give it one patch".into()),
        (json!({"Rivers": {"fill": "grey"}}), "fill must be #RRGGBB or #RRGGBBAA".into()),
        (json!({"Rivers": {"width": 21}}), "a patch's width is 0 to 20 points".into()),
        (json!({"Rivers": {"width": "2"}}), "a patch's width is 0 to 20 points".into()),
        (json!({"Rivers": {"shape": "circle"}}), "a patch's shape is \"box\" or \"line\"".into()),
        (json!({"Rivers": {"colour": "#000000"}}), "a patch takes fill, outline, width and shape, not 'colour'".into()),
        (json!({&point: {"shape": "box"}}), format!("'{point}' is a point layer")),
        (json!({"Rivers": 3}), "patches is ".into()),
        (json!(["Rivers"]), "patches is ".into()),
        (json!({"Rivers": {"fill": "#000000"}, "rivers": {"fill": "#000000"}}), "names layer 'Rivers' twice".into()),
    ] {
        let before = serde_json::to_value(&s.project).unwrap();
        let undo = s.undo_label();
        for (command, p) in [
            ("layout.update", json!({"element": legend, "title": "Changed", "patches": given})),
            ("layout.addElement", json!({"kind": "legend", "patches": given})),
        ] {
            let err = s.run(command, &p).expect_err(&p.to_string()).to_string();
            assert!(err.contains(&said), "{p}: {err}");
            assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{p}");
            assert_eq!(s.undo_label(), undo, "{p}");
        }
    }
    let frame = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap().id;
    for (command, p) in [
        ("layout.update", json!({"element": frame, "patches": {"Rivers": {"fill": "#000000"}}})),
        ("layout.addElement", json!({"kind": "text", "text": "t", "patches": {"Rivers": {"fill": "#000000"}}})),
    ] {
        let err = s.run(command, &p).expect_err(&p.to_string()).to_string();
        assert!(err.contains("only legends take patches"), "{p}: {err}");
    }
}

#[test]
fn patches_follow_a_renamed_or_removed_layer_and_a_shared_name_is_said() {
    let dropped = |s: &Session| s.notices.iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedLegendSetting));
    let (mut s, legend) = laid_out();
    patch(&mut s, legend, json!({"Rivers": {"outline": "#FF0000"}}));
    s.notices.clear();
    s.run("layer.rename", &json!({"layer": "Rivers", "name": "Streams"})).unwrap();
    assert_eq!(patches(&s, legend), json!({"Streams": {"layer": {"outline": rgba("#FF0000")}}}));
    s.run("layer.remove", &json!({"layer": "Streams"})).unwrap();
    assert_eq!(patches(&s, legend), Value::Null);
    assert!(!dropped(&s), "{:?}", s.notices);
    // Onto a name another layer bears: they go, said.
    let (mut s, legend) = laid_out();
    patch(&mut s, legend, json!({"Rivers": {"outline": "#FF0000"}}));
    s.notices.clear();
    s.run("layer.rename", &json!({"layer": "Rivers", "name": "Countries"})).unwrap();
    assert_eq!(patches(&s, legend), Value::Null);
    let said = "'Rivers', renamed 'Countries', lost its patches in 1 legend(s)";
    assert!(
        s.notices.iter().any(|n| n.text.contains(said) && n.loss() == Some(rustgis_data::loss::LossCode::DroppedLegendSetting)),
        "{:?}",
        s.notices
    );
}

#[test]
fn patches_require_their_capability_saved_and_in_commands() {
    let (mut s, legend) = laid_out();
    let requires =
        |p: &Project| serde_json::to_value(p).unwrap()["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-legend-patches")));
    assert!(!requires(&s.project));
    patch(&mut s, legend, json!({"Rivers": {"fill": "#8C8C8C"}}));
    assert!(requires(&s.project));
    let layout = serde_json::to_string(&s.project.layouts[0]).unwrap();
    let step = |id: &str, params: Value| {
        let mut p = Project::default();
        p.tasks.push(
            serde_json::from_value(json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": id, "params": params}]})).unwrap(),
        );
        requires(&p)
    };
    let given = json!({"Rivers": {"fill": "#8C8C8C"}});
    let saved = r#","patches":{"Rivers":{"layer":{"fill":[140,140,140,255]}}}"#;
    let unpatched = layout.replace(saved, "");
    assert_ne!(unpatched, layout);
    // Patches that change nothing, which the import drops, need nothing.
    let empty = layout.replace(saved, r#","patches":{"Rivers":{"classes":{}},"Roads":{"layer":{}}}"#);
    assert_ne!(empty, layout);
    for (id, params, required) in [
        ("layout.addElement", json!({"kind": "legend", "patches": given}), true),
        ("layout.update", json!({"element": 3, "patches": given}), true),
        ("layout.update", json!({"element": 3, "patches": {"Countries": {"Africa": {"fill": "#000000"}}}}), true),
        ("layout.update", json!({"element": 3, "patches": {"Rivers": null}}), false),
        ("layout.update", json!({"element": 3, "patches": {"Countries": {"Africa": null}}}), false),
        ("layout.update", json!({"element": 3, "patches": {}}), false),
        ("layout.update", json!({"element": 3, "patches": null}), false),
        ("layout.import", json!({"text": layout}), true),
        ("layout.import", json!({"text": unpatched}), false),
        ("layout.import", json!({"text": empty}), false),
        ("script.run", json!({"script": format!("layout.update {}", json!({"element": 3, "patches": given}))}), true),
    ] {
        assert_eq!(step(id, params.clone()), required, "{id} {params}");
    }
}
