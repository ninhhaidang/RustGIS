//! The weight and colour of each level of a layout legend's texts (#3676).

use super::*;

/// A world layout and its legend.
fn laid_out() -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id.into();
    (s, legend)
}

/// The levels as the legend `id` saves them.
fn styles(s: &Session, id: u64) -> Value {
    let e = s.project.layouts[0].element(id as u32).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Legend"]["styles"].clone()
}

fn update(s: &mut Session, id: u64, mut params: Value) -> Result<Value, String> {
    params["element"] = json!(id);
    s.run("layout.update", &params)
}

fn requires_styles(saved: Value) -> bool {
    saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-legend-level-style")))
}

fn svg(s: &mut Session) -> String {
    rustgis_render::svg::layout_svg(&s.project.layouts[0], &mut s.project.maps, 72.0, &Default::default()).unwrap().0
}

const KEYS: [&str; 6] = ["titleBold", "titleColor", "layerNameBold", "layerNameColor", "labelBold", "labelColor"];

#[test]
fn a_legend_with_no_level_styled_saves_none() {
    let (mut s, legend) = laid_out();
    for key in KEYS {
        update(&mut s, legend, json!({key: null})).unwrap();
        assert_eq!(styles(&s, legend), Value::Null, "{key}");
    }
    update(&mut s, legend, json!({"labelColor": ""})).unwrap();
    assert_eq!(styles(&s, legend), Value::Null);
    assert!(!requires_styles(serde_json::to_value(&s.project).unwrap()));
}

#[test]
fn each_key_sets_its_own_and_leaves_the_rest() {
    let (mut s, legend) = laid_out();
    let plain = svg(&mut s);
    let depth = s.undo_depth();
    update(&mut s, legend, json!({"titleColor": "#DD0000"})).unwrap();
    assert_eq!(s.undo_depth(), depth + 1);
    assert_ne!(svg(&mut s), plain);
    let title = styles(&s, legend)["title"].clone();
    update(&mut s, legend, json!({"titleBold": false, "layerNameBold": true, "labelColor": "#0000DD"})).unwrap();
    assert_eq!(styles(&s, legend)["title"]["color"], title["color"]);
    assert_eq!(styles(&s, legend)["title"]["bold"], json!(false));
    assert_eq!(styles(&s, legend)["layer"], json!({"bold": true}));
    assert!(styles(&s, legend)["label"]["bold"].is_null() && !styles(&s, legend)["label"]["color"].is_null());
    assert!(requires_styles(serde_json::to_value(&s.project).unwrap()));
    // Another change keeps them.
    update(&mut s, legend, json!({"title": "Key"})).unwrap();
    assert_eq!(styles(&s, legend)["layer"], json!({"bold": true}));
    // `null` gives each back, and the last one leaves nothing.
    update(&mut s, legend, json!({"titleBold": null, "titleColor": null, "layerNameBold": null, "labelColor": null})).unwrap();
    assert_eq!(styles(&s, legend), Value::Null);
    for _ in 0..4 {
        s.run("edit.undo", &Value::Null).unwrap();
    }
    assert_eq!(styles(&s, legend), Value::Null);
    assert_eq!(svg(&mut s), plain);
}

#[test]
fn a_legend_is_added_with_its_levels_styled_by_a_command_or_a_script() {
    let (mut s, legend) = laid_out();
    let added = s.run("layout.addElement", &json!({"kind": "legend", "layerNameColor": "#DD0000", "labelBold": true})).unwrap();
    let added = added["element"].as_u64().unwrap();
    assert_eq!(styles(&s, added)["label"], json!({"bold": true}));
    assert!(!styles(&s, added)["layer"]["color"].is_null());
    let back: rustgis_map::layout::Layout = serde_json::from_str(&serde_json::to_string(&s.project.layouts[0]).unwrap()).unwrap();
    assert_eq!(back, s.project.layouts[0]);
    s.run("script.run", &json!({"script": format!("layout.update {}", json!({"element": legend, "labelBold": true}))})).unwrap();
    assert_eq!(styles(&s, legend), json!({"label": {"bold": true}}));
}

#[test]
fn a_bad_value_or_another_kind_of_element_is_refused() {
    let (mut s, legend) = laid_out();
    let text = s.run("layout.addElement", &json!({"kind": "text", "text": "a"})).unwrap()["element"].as_u64().unwrap();
    let before = serde_json::to_value(&s.project).unwrap();
    for (key, bad, said) in [
        ("titleBold", json!("yes"), "titleBold is true or false"),
        ("layerNameBold", json!(1), "layerNameBold is true or false"),
        ("labelColor", json!("red"), "labelColor must be #RRGGBB or #RRGGBBAA"),
        ("titleColor", json!(7), "titleColor must be #RRGGBB or #RRGGBBAA"),
    ] {
        for err in
            [update(&mut s, legend, json!({key: bad.clone()})), s.run("layout.addElement", &json!({"kind": "legend", key: bad.clone()}))]
        {
            let err = err.expect_err(key);
            assert!(err.contains(said), "{key}: {err}");
        }
    }
    for key in KEYS {
        let value = if key.ends_with("Bold") { json!(true) } else { json!("#DD0000") };
        for err in [
            update(&mut s, text, json!({key: value.clone()})),
            s.run("layout.addElement", &json!({"kind": "text", "text": "b", key: value.clone()})),
        ] {
            let err = err.expect_err(key);
            assert!(err.contains("only legends take"), "{key}: {err}");
        }
    }
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
}

#[test]
fn a_styled_level_requires_its_capability_wherever_it_is_saved() {
    let (mut s, legend) = laid_out();
    let plain = serde_json::to_string(&s.project.layouts[0]).unwrap();
    update(&mut s, legend, json!({"labelBold": true})).unwrap();
    let text = serde_json::to_string(&s.project).unwrap();
    let again: Project = serde_json::from_str(&text).unwrap();
    assert_eq!(serde_json::to_string(&again).unwrap(), text);
    let styled = serde_json::to_string(&s.project.layouts[0]).unwrap();
    // A layout whose only level value can't be read styles nothing.
    let mut damaged: Value = serde_json::from_str(&plain).unwrap();
    let elements = damaged["elements"].as_array_mut().unwrap();
    elements.iter_mut().find(|e| e["id"] == json!(legend)).unwrap()["kind"]["Legend"]["styles"] = json!({"title": 3});
    let damaged = damaged.to_string();
    let requires = |id: &str, params: Value| {
        let mut p = Project::default();
        p.tasks.push(
            serde_json::from_value(json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": id, "params": params}]})).unwrap(),
        );
        requires_styles(serde_json::to_value(&p).unwrap())
    };
    for (id, params, required) in [
        ("layout.addElement", json!({"kind": "legend", "titleColor": "#DD0000"}), true),
        ("layout.update", json!({"element": 3, "layerNameBold": false}), true),
        ("layout.update", json!({"element": 3, "layerNameBold": null, "labelColor": null}), false),
        ("layout.import", json!({"text": styled}), true),
        ("layout.import", json!({"text": plain}), false),
        ("layout.import", json!({"text": damaged}), false),
        ("report.existingTemplate", json!({"text": styled}), true),
        ("report.existingTemplate", json!({"text": damaged}), false),
        ("script.run", json!({"script": format!("layout.update {}", json!({"element": 3, "labelBold": true}))}), true),
    ] {
        assert_eq!(requires(id, params.clone()), required, "{id} {params}");
    }
}

/// The notices among `notices` that say levels left unset, as losses a strict script sees.
fn dropped<'a>(notices: impl IntoIterator<Item = &'a crate::Notice>) -> Vec<String> {
    let code = Some(rustgis_data::loss::LossCode::DroppedValue);
    notices.into_iter().filter(|n| n.loss() == code).map(|n| n.text.clone()).collect()
}

/// A damaged file's value is unset, so the project opens; the rest of the level stays, and the
/// legend is said as a loss, by an import and by opening a project.
#[test]
fn a_files_bad_level_value_is_unset_and_said() {
    let (mut s, legend) = laid_out();
    let mut read = |value: Value| {
        let set = |layout: &mut Value| {
            let e = layout["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == json!(legend)).unwrap();
            e["kind"]["Legend"]["styles"] = value.clone();
        };
        let mut layout = serde_json::to_value(&s.project.layouts[0]).unwrap();
        set(&mut layout);
        let text = layout.to_string();
        let mut project = serde_json::to_value(&s.project).unwrap();
        set(&mut project["layouts"][0]);
        let mut layout: rustgis_map::layout::Layout = serde_json::from_value(layout).unwrap();
        let repairs = layout.clamp();
        let kept = serde_json::to_value(&layout.element(legend as u32).unwrap().kind).unwrap()["Legend"]["styles"].clone();
        let mark = s.notice_mark();
        s.run("layout.import", &json!({"text": text})).unwrap();
        let imported = dropped(s.notices_since(mark));
        let opened = Session::new(Project::from_json(&project.to_string()).unwrap());
        let opened = dropped(&opened.notices);
        assert_eq!(imported.len(), opened.len(), "{value}: {imported:?} {opened:?}");
        (kept, repairs.styles_unread, repairs.elements_adjusted, imported.len())
    };
    for fine in [Value::Null, json!({}), json!({"title": null, "label": {"bold": null, "color": null}})] {
        assert_eq!(read(fine.clone()), (Value::Null, 0, 0, 0), "{fine}");
    }
    for bad in [
        json!(7),
        json!("x"),
        json!([]),
        json!({"title": 3}),
        json!({"layer": []}),
        json!({"label": {"bold": "yes"}}),
        json!({"label": {"color": 4}}),
        json!({"label": {"colour": "#DD0000"}}),
        json!({"lable": {"bold": true}}),
    ] {
        assert_eq!(read(bad.clone()), (Value::Null, 1, 0, 1), "{bad}");
    }
    assert_eq!(read(json!({"label": {"bold": true, "color": "nope"}, "title": []})), (json!({"label": {"bold": true}}), 1, 0, 1));
}

/// A null level key means nothing to an element that isn't a legend, whose text fit it leaves be.
#[test]
fn a_null_level_key_says_nothing_of_another_element() {
    let (mut s, _) = laid_out();
    let text = s.run("layout.addElement", &json!({"kind": "text", "text": "one\ntwo\nthree\nfour", "w": 20, "h": 4})).unwrap()["element"]
        .as_u64()
        .unwrap();
    for key in ["titleBold", "titleColor"] {
        let mark = s.notice_mark();
        update(&mut s, text, json!({key: null})).unwrap();
        assert!(s.notices_since(mark).is_empty(), "{key}: {:?}", s.notices_since(mark).iter().map(|n| &n.text).collect::<Vec<_>>());
    }
}

#[test]
fn a_levels_weight_is_checked_for_the_legends_fit() {
    let (mut s, legend) = laid_out();
    // A box too short for its rows, so whatever checks the fit says so.
    update(&mut s, legend, json!({"w": 90, "h": 8})).unwrap();
    for params in [json!({"labelBold": true}), json!({"layerNameBold": null})] {
        s.notices.clear();
        update(&mut s, legend, params.clone()).unwrap();
        assert!(s.notices.iter().any(|n| n.text.starts_with("the legend")), "{params}");
    }
}

const LONG: &str = "A very long legend title that is much wider than the box it has to fit in";

/// A title drawn without ink loses no line, whether the ink is its own or the legend's (#3129).
#[test]
fn only_a_title_drawn_with_ink_loses_lines() {
    let (mut s, legend) = laid_out();
    update(&mut s, legend, json!({"title": LONG, "w": 30, "h": 6})).unwrap();
    let cut = |s: &Session| {
        let losses = crate::render::layout::text_losses(&s.project.layouts[0], &s.project.maps, 96.0, &Default::default());
        losses.iter().any(|l| u64::from(l.id) == legend)
    };
    assert!(cut(&s));
    for (ink, title, expected) in
        [(json!(null), json!("#00000000"), false), (json!("#00000000"), json!("#112233"), true), (json!("#00000000"), json!(null), false)]
    {
        update(&mut s, legend, json!({"color": ink.clone(), "titleColor": title.clone()})).unwrap();
        assert_eq!(cut(&s), expected, "{ink} {title}");
    }
}

/// A title's weight changes the lines it wraps to, and `null` gives a title without ink its legend's
/// back, so each says what the box has no height for.
#[test]
fn a_titles_weight_says_the_lines_it_loses() {
    let (mut s, legend) = laid_out();
    update(&mut s, legend, json!({"title": LONG, "w": 30, "h": 6})).unwrap();
    for params in [json!({"titleBold": false}), json!({"titleBold": null}), json!({"titleColor": "#00000000"}), json!({"titleColor": null})]
    {
        let mark = s.notice_mark();
        update(&mut s, legend, params.clone()).unwrap();
        let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
        let drawn = params["titleColor"] != json!("#00000000");
        assert_eq!(said.iter().any(|t| !t.starts_with("the legend")), drawn, "{params}: {said:?}");
    }
}

/// A legend drawn without ink loses no subtitle off the page, though its title has its own.
#[test]
fn a_subtitle_without_ink_loses_nothing_off_the_page() {
    let (mut s, legend) = laid_out();
    let x = s.project.layouts[0].width - 20.0;
    update(&mut s, legend, json!({"title": "T", "titleColor": "#112233", "subtitle": LONG, "x": x, "w": 20, "h": 60})).unwrap();
    let cut = |s: &Session| {
        let losses = crate::render::layout::text_losses(&s.project.layouts[0], &s.project.maps, 96.0, &Default::default());
        losses.iter().any(|l| u64::from(l.id) == legend)
    };
    assert!(cut(&s));
    update(&mut s, legend, json!({"color": "#00000000"})).unwrap();
    assert!(!cut(&s));
}

const SIZE_KEYS: [&str; 3] = ["titleSizeFactor", "layerNameSizeFactor", "labelSizeFactor"];

#[test]
fn each_size_key_sets_its_own_and_leaves_the_rest() {
    let (mut s, legend) = laid_out();
    let plain = svg(&mut s);
    update(&mut s, legend, json!({"labelBold": true})).unwrap();
    let bold = svg(&mut s);
    for (key, level) in SIZE_KEYS.into_iter().zip(["title", "layer", "label"]) {
        let before = styles(&s, legend);
        update(&mut s, legend, json!({key: 1.5})).unwrap();
        assert_eq!(styles(&s, legend)[level]["size"], json!(1.5), "{key}");
        assert_ne!(svg(&mut s), bold, "{key}");
        assert_eq!(styles(&s, legend)["label"]["bold"], json!(true), "{key}");
        let back: rustgis_map::layout::Layout = serde_json::from_str(&serde_json::to_string(&s.project.layouts[0]).unwrap()).unwrap();
        assert_eq!(back, s.project.layouts[0]);
        update(&mut s, legend, json!({key: null})).unwrap();
        assert_eq!(styles(&s, legend), before, "{key}");
        assert_eq!(svg(&mut s), bold, "{key}");
    }
    s.run("script.run", &json!({"script": format!("layout.update {}", json!({"element": legend, "titleSizeFactor": 2}))})).unwrap();
    assert_eq!(styles(&s, legend)["title"], json!({"size": 2.0}));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(styles(&s, legend), json!({"label": {"bold": true}}));
    let added = s.run("layout.addElement", &json!({"kind": "legend", "layerNameSizeFactor": 0.5, "labelSizeFactor": 3})).unwrap();
    let added = added["element"].as_u64().unwrap();
    assert_eq!(styles(&s, added), json!({"layer": {"size": 0.5}, "label": {"size": 3.0}}));
    update(&mut s, legend, json!({"labelBold": null})).unwrap();
    assert_eq!(svg_without(&mut s, added), plain);
}

/// The first layout's SVG without the element `id`.
fn svg_without(s: &mut Session, id: u64) -> String {
    s.run("layout.removeElement", &json!({"element": id})).unwrap();
    svg(s)
}

#[test]
fn a_size_out_of_range_or_on_another_element_is_refused() {
    let (mut s, legend) = laid_out();
    let text = s.run("layout.addElement", &json!({"kind": "text", "text": "a"})).unwrap()["element"].as_u64().unwrap();
    let before = serde_json::to_value(&s.project).unwrap();
    for key in SIZE_KEYS {
        for bad in [json!(0.1), json!(9), json!("big"), json!(true)] {
            for err in [
                update(&mut s, legend, json!({key: bad.clone()})),
                s.run("layout.addElement", &json!({"kind": "legend", key: bad.clone()})),
            ] {
                let err = err.expect_err(key);
                assert!(err.contains(&format!("{key} is a number of times its usual size, 0.5 to 3")), "{key} {bad}: {err}");
            }
        }
        for err in [update(&mut s, text, json!({key: 2})), s.run("layout.addElement", &json!({"kind": "text", "text": "b", key: 2}))] {
            let err = err.expect_err(key);
            assert!(err.contains(&format!("only legends take {key}")), "{key}: {err}");
        }
    }
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
}

#[test]
fn a_sized_level_requires_its_capability_wherever_it_is_saved() {
    let sized = |saved: Value| saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-legend-level-size")));
    let (mut s, legend) = laid_out();
    update(&mut s, legend, json!({"labelBold": true})).unwrap();
    assert!(!sized(serde_json::to_value(&s.project).unwrap()), "a weight alone asks no more than it did");
    let weighted = serde_json::to_string(&s.project.layouts[0]).unwrap();
    update(&mut s, legend, json!({"labelSizeFactor": 2})).unwrap();
    assert!(sized(serde_json::to_value(&s.project).unwrap()));
    let text = serde_json::to_string(&s.project.layouts[0]).unwrap();
    for (id, params, required) in [
        ("layout.addElement", json!({"kind": "legend", "titleSizeFactor": 2}), true),
        ("layout.update", json!({"element": 3, "layerNameSizeFactor": 0.5}), true),
        ("layout.update", json!({"element": 3, "labelSizeFactor": null, "labelBold": true}), false),
        ("layout.import", json!({"text": text}), true),
        ("layout.import", json!({"text": weighted}), false),
        ("report.existingTemplate", json!({"text": text}), true),
        ("script.run", json!({"script": format!("layout.update {}", json!({"element": 3, "labelSizeFactor": 2}))}), true),
    ] {
        let mut p = Project::default();
        p.tasks.push(
            serde_json::from_value(json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": id, "params": params}]})).unwrap(),
        );
        assert_eq!(sized(serde_json::to_value(&p).unwrap()), required, "{id} {params}");
    }
}

/// A file's size that isn't a number is unset and said as the other level values are; one out of
/// range is brought into it, as an element's other numbers are.
#[test]
fn a_files_bad_size_is_unset_and_one_out_of_range_brought_into_it() {
    let (s, legend) = laid_out();
    let read = |value: Value| {
        let mut layout = serde_json::to_value(&s.project.layouts[0]).unwrap();
        let elements = layout["elements"].as_array_mut().unwrap();
        elements.iter_mut().find(|e| e["id"] == json!(legend)).unwrap()["kind"]["Legend"]["styles"] = json!({"label": {"size": value}});
        let mut layout: rustgis_map::layout::Layout = serde_json::from_value(layout).unwrap();
        let repairs = layout.clamp();
        let kept = serde_json::to_value(&layout.element(legend as u32).unwrap().kind).unwrap()["Legend"]["styles"]["label"]["size"].clone();
        (kept, repairs.styles_unread, repairs.elements_adjusted)
    };
    assert_eq!(read(json!(2)), (json!(2.0), 0, 0));
    assert_eq!(read(json!(null)), (Value::Null, 0, 0));
    assert_eq!(read(json!("big")), (Value::Null, 1, 0));
    assert_eq!(read(json!(9)), (json!(3.0), 0, 1));
    assert_eq!(read(json!(0.1)), (json!(0.5), 0, 1));
}

#[test]
fn a_levels_size_is_checked_for_the_legends_fit() {
    let (mut s, legend) = laid_out();
    update(&mut s, legend, json!({"w": 90, "h": 8})).unwrap();
    for key in SIZE_KEYS {
        for value in [json!(2), json!(null)] {
            s.notices.clear();
            update(&mut s, legend, json!({key: value.clone()})).unwrap();
            assert!(s.notices.iter().any(|n| n.text.starts_with("the legend")), "{key} {value}");
        }
    }
}

/// A title that fits its box at its own size and not at twice it says what is left out.
#[test]
fn a_larger_title_says_the_lines_it_loses() {
    let (mut s, legend) = laid_out();
    // At the page's left, so a box that wide runs off nothing.
    update(&mut s, legend, json!({"title": LONG, "x": 5, "y": 5, "w": 200, "h": 9})).unwrap();
    let cut = |s: &Session| {
        let losses = crate::render::layout::text_losses(&s.project.layouts[0], &s.project.maps, 96.0, &Default::default());
        losses.iter().any(|l| u64::from(l.id) == legend)
    };
    assert!(!cut(&s));
    let mark = s.notice_mark();
    update(&mut s, legend, json!({"titleSizeFactor": 2})).unwrap();
    assert!(cut(&s));
    assert!(s.notices_since(mark).iter().any(|n| !n.text.starts_with("the legend")));
    // A legend added with one says it too.
    let mark = s.notice_mark();
    let params = json!({"kind": "legend", "title": LONG, "titleSizeFactor": 2, "x": 5, "y": 5, "w": 200, "h": 9});
    s.run("layout.addElement", &params).unwrap();
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert!(said.iter().any(|t| !t.starts_with("the legend")), "{said:?}");
}

/// A size of 1 is the usual one: it draws as none, so nothing is saved or required for it.
#[test]
fn a_size_of_one_is_stored_as_unset() {
    let sized = |saved: Value| saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-legend-level-size")));
    let (mut s, legend) = laid_out();
    for key in SIZE_KEYS {
        update(&mut s, legend, json!({key: 2})).unwrap();
        update(&mut s, legend, json!({key: 1})).unwrap();
        assert_eq!(styles(&s, legend), Value::Null, "{key}");
    }
    let added = s.run("layout.addElement", &json!({"kind": "legend", "labelSizeFactor": 1.0})).unwrap()["element"].as_u64().unwrap();
    assert_eq!(styles(&s, added), Value::Null);
    assert!(!sized(serde_json::to_value(&s.project).unwrap()));
    let mut p = Project::default();
    p.tasks.push(
        serde_json::from_value(
            json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": "layout.update", "params": {"element": 3, "labelSizeFactor": 1}}]}),
        )
        .unwrap(),
    );
    assert!(!sized(serde_json::to_value(&p).unwrap()));
    // A file that says 1 says nothing either, and is no repair.
    let mut layout = serde_json::to_value(&s.project.layouts[0]).unwrap();
    let elements = layout["elements"].as_array_mut().unwrap();
    elements.iter_mut().find(|e| e["id"] == json!(legend)).unwrap()["kind"]["Legend"]["styles"] = json!({"label": {"size": 1}});
    let mut layout: rustgis_map::layout::Layout = serde_json::from_value(layout).unwrap();
    let repairs = layout.clamp();
    assert_eq!((repairs.styles_unread, repairs.elements_adjusted), (0, 0));
    assert!(!layout.element(legend as u32).unwrap().kind.legend_uses_styles());
}

/// A box that holds the legend at its usual sizes says what it loses at a larger one.
#[test]
fn a_larger_size_is_what_makes_a_legend_not_fit() {
    for key in SIZE_KEYS {
        let (mut s, legend) = laid_out();
        s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
        let said = |s: &mut Session, params: Value| {
            s.notices.clear();
            update(s, legend, params).unwrap();
            s.notices.iter().any(|n| n.text.starts_with("the legend"))
        };
        // The shortest box that holds it, by a key that checks the fit and changes no size.
        let h = (20..600).find(|h| !said(&mut s, json!({"w": 150, "h": h, "labelBold": null}))).expect("a box that holds it");
        assert!(said(&mut s, json!({key: 2})), "{key} at {h} mm");
        assert!(!said(&mut s, json!({key: null})), "{key} at {h} mm");
    }
}

/// `null` gives a level its own weight, ink or size back, so a locked legend refuses it.
#[test]
fn a_locked_legend_keeps_its_levels_through_a_null() {
    let (mut s, legend) = laid_out();
    let styled = json!({
        "titleBold": false, "titleColor": "#DD0000", "titleSizeFactor": 2,
        "layerNameBold": false, "layerNameColor": "#DD0000", "layerNameSizeFactor": 2,
        "labelBold": true, "labelColor": "#DD0000", "labelSizeFactor": 2,
    });
    update(&mut s, legend, styled).unwrap();
    update(&mut s, legend, json!({"locked": true})).unwrap();
    let before = styles(&s, legend);
    for key in crate::cmd::layout::LEGEND_LEVEL_KEYS.iter().flat_map(|&(bold, color, size)| [bold, color, size]) {
        let err = update(&mut s, legend, json!({key: null})).expect_err(key);
        assert!(err.contains("locked"), "{key}: {err}");
        assert_eq!(styles(&s, legend), before, "{key}");
    }
    update(&mut s, legend, json!({"locked": false, "titleSizeFactor": null})).unwrap();
    assert!(styles(&s, legend)["title"]["size"].is_null());
    // To an element that isn't a legend the keys' null is no change, locked or not.
    let text = s.run("layout.addElement", &json!({"kind": "text", "text": "a"})).unwrap()["element"].as_u64().unwrap();
    update(&mut s, text, json!({"locked": true})).unwrap();
    update(&mut s, text, json!({"labelSizeFactor": null})).unwrap();
}
