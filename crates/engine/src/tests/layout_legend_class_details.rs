//! What a legend writes for a class (#5196): given class by class as one undo step, refused when
//! wrong, following a renamed layer, saved with its capability; a file's text kept.

use super::*;
use rustgis_data::loss::LossCode;

/// A layout whose legend lists Countries by continent and Rivers in one symbol.
fn laid_out() -> (Session, u64) {
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id.into();
    (s, legend)
}

/// The legend's saved class details.
fn details(s: &Session, legend: u64) -> Value {
    let e = s.project.layouts[0].element(legend as u32).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Legend"]["class_details"].clone()
}

fn give(s: &mut Session, legend: u64, given: Value) {
    s.run("layout.update", &json!({"element": legend, "classDetails": given})).unwrap();
}

/// A class's code and title are given apart, one not named staying; `null`, `{}` and blank texts take
/// them off, and taking off isn't checked against what the layer lists.
#[test]
fn details_are_given_class_by_class_undone_and_taken_off() {
    let (mut s, legend) = laid_out();
    let depth = s.undo_depth();
    give(
        &mut s,
        legend,
        json!({" countries ": {"Africa": {"title": "The south"}, "Asia": {"title": "The east"}, "Europe": {"title": " "}}}),
    );
    // Kept under the layer's name as the map spells it.
    let kept = json!({"Countries": {"Africa": {"title": "The south"}, "Asia": {"title": "The east"}}});
    assert_eq!(details(&s, legend), kept);
    assert_eq!(s.undo_depth(), depth + 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(details(&s, legend), Value::Null);
    s.run("edit.redo", &Value::Null).unwrap();
    s.run("layout.update", &json!({"element": legend, "classDetails": null})).unwrap();
    assert_eq!(details(&s, legend), kept);
    give(&mut s, legend, json!({"Countries": {"Africa": {"title": "A"}, "Asia": null, "Gone": null}}));
    assert_eq!(details(&s, legend), json!({"Countries": {"Africa": {"title": "A"}}}));
    for (given, left) in [
        (json!({"code": "Af"}), json!({"code": "Af", "title": "A"})),
        (json!({"title": "B"}), json!({"code": "Af", "title": "B"})),
        (json!({"title": null}), json!({"code": "Af"})),
        (json!({"code": " ", "title": "C"}), json!({"title": "C"})),
    ] {
        give(&mut s, legend, json!({"Countries": {"Africa": given}}));
        assert_eq!(details(&s, legend), json!({"Countries": {"Africa": left}}));
    }
    for off in [json!({"Countries": {"Africa": {}}}), json!({"Countries": null}), json!({})] {
        give(&mut s, legend, json!({"Countries": {"Africa": {"title": "A"}}}));
        give(&mut s, legend, off);
        assert_eq!(details(&s, legend), Value::Null);
    }
    s.run("layout.addElement", &json!({"kind": "legend", "classDetails": {"Countries": {"Asia": {"title": "As"}}}})).unwrap();
    let added = s.project.layouts[0].elements.last().unwrap().id.into();
    assert_eq!(details(&s, added), json!({"Countries": {"Asia": {"title": "As"}}}));
}

#[test]
fn wrong_details_are_refused_and_change_nothing() {
    let (mut s, legend) = laid_out();
    let africa = |d: Value| json!({"Countries": {"Africa": d}});
    for (given, said) in [
        (json!({"Roads": {"a": {"title": "b"}}}), "no layer 'Roads'"),
        (json!({"Countries": {"africa": {"title": "b"}}}), "'Countries' lists no class 'africa'"),
        (json!({"Rivers": {"a": {"title": "b"}}}), "'Rivers' has no classes to give details"),
        (africa(json!({"title": "x".repeat(201)})), "a class's title is at most 200 characters ('Africa' of 'Countries' has 201)"),
        (africa(json!({"code": "x".repeat(21)})), "a class's code is at most 20 characters ('Africa' of 'Countries' has 21)"),
        (africa(json!({"code": "a", "text": "b"})), "a class's details are its code and title: a legend draws no 'text' for one"),
        (africa(json!({"code": 3})), "classDetails is an object"),
        (africa(json!({"title": 3})), "classDetails is an object"),
        (africa(json!(3)), "classDetails is an object"),
        (africa(json!("Af")), "classDetails is an object"),
        (json!({"Countries": "Africa"}), "classDetails is an object"),
        (json!(["Countries"]), "classDetails is an object"),
        (json!({"Countries": {"Africa": {"title": "a"}}, "countries": {"Asia": {"title": "b"}}}), "names layer 'Countries' twice"),
    ] {
        let before = serde_json::to_value(&s.project).unwrap();
        for (command, p) in [
            ("layout.update", json!({"element": legend, "title": "Changed", "classDetails": given})),
            ("layout.addElement", json!({"kind": "legend", "classDetails": given})),
        ] {
            let err = s.run(command, &p).expect_err(&p.to_string()).to_string();
            assert!(err.contains(said), "{p}: {err}");
            assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{p}");
        }
    }
    let frame = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap().id;
    for (command, p) in [
        ("layout.update", json!({"element": frame, "classDetails": {}})),
        ("layout.addElement", json!({"kind": "text", "text": "t", "classDetails": {}})),
    ] {
        let err = s.run(command, &p).expect_err(&p.to_string()).to_string();
        assert!(err.contains("only legends take classDetails"), "{p}: {err}");
    }
}

/// A title takes the label's place, so a class given a text for its label too is refused, however
/// the two are given, saying how to take off either.
#[test]
fn a_title_beside_a_class_label_is_refused() {
    let (mut s, legend) = laid_out();
    let said = r#"'Africa' of 'Countries' has a text in classLabels and a title in classDetails: give it one of them. Take off its text with classLabels {"Countries":{"Africa":null}}, or its details, the title among them, with classDetails {"Countries":{"Africa":null}}"#;
    let (label, title) = (json!({"Countries": {"Africa": "Afrika"}}), json!({"Countries": {"Africa": {"title": "The south"}}}));
    let refused = |s: &mut Session, command: &str, p: Value| assert_eq!(s.run(command, &p).unwrap_err().to_string(), said, "{p}");
    refused(&mut s, "layout.addElement", json!({"kind": "legend", "classLabels": label, "classDetails": title}));
    s.run("layout.update", &json!({"element": legend, "classLabels": label})).unwrap();
    refused(&mut s, "layout.update", json!({"element": legend, "classDetails": title}));
    // One given in the other's place, in one command.
    s.run("layout.update", &json!({"element": legend, "classLabels": {}, "classDetails": title})).unwrap();
    refused(&mut s, "layout.update", json!({"element": legend, "classLabels": label}));
    // As the refusal says.
    s.run("layout.update", &json!({"element": legend, "classDetails": {"Countries": {"Africa": null}}, "classLabels": label})).unwrap();
}

/// A class a file gives both a label's text and a title doesn't stand in the way of another's: only
/// those the command names are checked, in any spelling of their layer.
#[test]
fn a_files_class_with_both_leaves_the_others_free() {
    let (mut s, legend) = laid_out();
    s.run("layout.update", &json!({"element": legend, "classLabels": {"Countries": {"Africa": "Afrika"}}})).unwrap();
    let mut saved = serde_json::to_value(&s.project.layouts[0]).unwrap();
    let kind = saved["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == json!(legend)).unwrap();
    kind["kind"]["Legend"]["class_details"] = json!({"Countries": {"Africa": {"title": "The south"}}});
    s.run("layout.import", &json!({"text": saved.to_string()})).unwrap();
    let mut run = |given: Value| {
        let mut p = json!({"layout": 1, "element": legend});
        p.as_object_mut().unwrap().extend(given.as_object().unwrap().clone());
        s.run("layout.update", &p).map_err(|e| e.to_string())
    };
    run(json!({"classDetails": {"Countries": {"Asia": {"title": "The east"}}}})).unwrap();
    run(json!({"classLabels": {"Countries": {"Europe": "Europa"}}})).unwrap();
    for key in ["classDetails", "classLabels"] {
        let given = if key == "classLabels" { json!("Afrique") } else { json!({"title": "South"}) };
        let err = run(json!({key: {" COUNTRIES": {"Africa": given}}})).unwrap_err();
        assert!(err.contains("'Africa' of 'Countries' has a text in classLabels and a title"), "{err}");
    }
    // Its code alone doesn't touch the title.
    run(json!({"classDetails": {"Countries": {"Africa": {"code": "Af"}}}})).unwrap();
    run(json!({"classDetails": {"Countries": {"Africa": null}}})).unwrap();
}

/// An SVG has the code as text in the legend, as it has the title.
#[test]
fn a_code_is_written_in_an_svg() {
    let (mut s, legend) = laid_out();
    give(&mut s, legend, json!({"Countries": {"Africa": {"code": "Af", "title": "The south"}}}));
    let layout = s.project.layouts[0].clone();
    let (svg, _) = crate::render::svg::layout_svg(&layout, &mut s.project.maps, 72.0, &Default::default()).unwrap();
    for text in ["Af", "The south"] {
        assert!(svg.contains(&format!(r#"aria-label="{text}""#)), "{text}");
    }
}

#[test]
fn details_follow_a_renamed_or_removed_layer_and_are_said_when_lost() {
    let (mut s, legend) = laid_out();
    let africa = json!({"Africa": {"title": "Af"}});
    give(&mut s, legend, json!({"Countries": africa}));
    s.run("layer.rename", &json!({"layer": "Countries", "name": "Nations"})).unwrap();
    assert_eq!(details(&s, legend), json!({"Nations": africa}));
    s.notices.clear();
    s.run("layer.rename", &json!({"layer": "Nations", "name": "Rivers"})).unwrap();
    assert_eq!(details(&s, legend), Value::Null);
    let said = "'Nations', renamed 'Rivers', lost its class details in 1 legend(s): another layer is called 'Rivers', and a legend gives class details by layer name";
    assert!(s.notices.iter().any(|n| n.text == said && n.loss == Some(LossCode::DroppedLegendSetting)), "{:?}", s.notices);
    let (mut s, legend) = laid_out();
    give(&mut s, legend, json!({"Countries": africa}));
    s.run("layer.remove", &json!({"layer": "Countries"})).unwrap();
    assert_eq!(details(&s, legend), Value::Null);
}

/// A text a file gives beside a code and a title is kept, though not drawn, which is said on opening
/// it: a title given since takes the place of the title alone.
#[test]
fn a_files_text_is_kept_and_said_not_to_be_drawn() {
    let (mut s, legend) = laid_out();
    let mut saved = serde_json::to_value(&s.project).unwrap();
    let of_file = json!({"Countries": {"Africa": {"code": "Af", "title": "T", "text": "t"}, "Asia": {"code": "As"}}});
    let elements = saved["layouts"][0]["elements"].as_array_mut().unwrap();
    elements.iter_mut().find(|e| e["id"] == json!(legend)).unwrap()["kind"]["Legend"]["class_details"] = of_file.clone();
    let layout = saved["layouts"][0].to_string();
    let said = "1 legend(s) give classes a text (classDetails), which is kept but not drawn: a legend draws their codes and titles alone";
    let told = |s: &Session| s.notices.iter().filter(|n| n.text == said && n.loss == Some(LossCode::DroppedLegendDetail)).count();
    s.notices.clear();
    s.run("layout.import", &json!({"text": layout})).unwrap();
    assert_eq!(told(&s), 1, "{:?}", s.notices);
    let path = std::env::temp_dir().join(format!("rustgis-class-texts-{}.rgis", std::process::id()));
    std::fs::write(&path, saved.to_string()).unwrap();
    s.notices.clear();
    s.run("project.open", &json!({"path": path})).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(told(&s), 1, "{:?}", s.notices);
    assert_eq!(details(&s, legend), of_file);
    #[cfg(not(target_arch = "wasm32"))]
    {
        let recovered = crate::cmd::project::recovery_base(&saved.to_string(), false).unwrap();
        assert_eq!(told(&recovered), 1, "{:?}", recovered.notices);
    }
    give(&mut s, legend, json!({"Countries": {"Africa": {"title": "South"}, "Asia": null}}));
    assert_eq!(details(&s, legend), json!({"Countries": {"Africa": {"code": "Af", "title": "South", "text": "t"}}}));
    // A blank or null title clears only the title, keeping the code and the file's text.
    give(&mut s, legend, json!({"Countries": {"Africa": {"title": " "}}}));
    assert_eq!(details(&s, legend), json!({"Countries": {"Africa": {"code": "Af", "text": "t"}}}));
    give(&mut s, legend, json!({"Countries": {"Africa": {"title": "South"}}}));
    give(&mut s, legend, json!({"Countries": {"Africa": {"title": null}}}));
    assert_eq!(details(&s, legend), json!({"Countries": {"Africa": {"code": "Af", "text": "t"}}}));
    // `{}` takes off all the class holds, including the file's text.
    give(&mut s, legend, json!({"Countries": {"Africa": {}}}));
    assert_eq!(details(&s, legend), Value::Null);
}

/// A legend with codes or titles needs a reader that knows them, in a project, a saved command or a layout
/// file, which brings them along; an empty or blank one doesn't.
#[test]
fn details_require_their_capability_and_travel_in_a_layout_file() {
    const TITLES: &str = "layout-legend-class-titles";
    let (mut s, legend) = laid_out();
    let needs = |p: &Project| {
        let all = serde_json::to_value(p).unwrap()["requires"].clone();
        [TITLES].into_iter().filter(|n| all.as_array().is_some_and(|r| r.contains(&json!(n)))).collect::<Vec<_>>()
    };
    assert!(needs(&s.project).is_empty());
    let titled = json!({"Countries": {"Africa": {"title": "t"}}});
    give(&mut s, legend, titled.clone());
    assert_eq!(needs(&s.project), [TITLES]);
    let text = serde_json::to_string(&s.project).unwrap();
    assert_eq!(serde_json::to_string(&serde_json::from_str::<Project>(&text).unwrap()).unwrap(), text);
    let layout = serde_json::to_string(&s.project.layouts[0]).unwrap();
    s.run("layout.import", &json!({"text": layout})).unwrap();
    let copy = s.project.layouts.last().unwrap().elements.iter().find(|e| e.kind.code() == "legend").unwrap();
    assert_eq!(serde_json::to_value(&copy.kind).unwrap()["Legend"]["class_details"], titled);
    let blank = json!({"Countries": {"Africa": {"title": " "}, "Asia": null}});
    let script = |given: &Value| json!({"script": format!("layout.update {}", json!({"element": 3, "classDetails": given}))});
    for (id, params, required) in [
        ("layout.addElement", json!({"kind": "legend", "classDetails": titled}), &[TITLES][..]),
        ("layout.update", json!({"element": 3, "classDetails": blank}), &[]),
        ("layout.update", json!({"element": 3, "classDetails": {}}), &[]),
        ("layout.import", json!({"text": layout}), &[TITLES]),
        ("layout.import", json!({"text": layout.replace("\"title\":\"t\"", "\"title\":\" \"")}), &[]),
        ("layout.update", json!({"element": 3, "classDetails": {"Countries": {"Africa": {"code": "Af"}}}}), &[TITLES]),
        ("script.run", script(&titled), &[TITLES]),
    ] {
        let mut p = Project::default();
        p.tasks.push(
            serde_json::from_value(json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": id, "params": params}]})).unwrap(),
        );
        assert_eq!(needs(&p), required, "{id} {params}");
    }
}
