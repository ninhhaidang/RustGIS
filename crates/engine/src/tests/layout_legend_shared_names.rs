//! A legend's lists name layers, and reach every layer of the name (#3288).

use super::*;

/// A world layout and its legend.
fn laid_out() -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id.into();
    (s, legend)
}

/// The active map's layer `name`, as inputs bind it.
fn binding(s: &Session, name: &str) -> (u64, u32) {
    (s.map().instance_id(), s.map().layer_by_name(name).unwrap().id)
}

/// The layers `id` binds for `p`, in order.
fn bound(s: &Session, id: &str, p: &Value) -> Vec<(u64, u32)> {
    let spec = crate::cmd::all().into_iter().find(|c| c.id == id).unwrap();
    let mut layers = spec.inputs.unwrap()(&crate::cmd::InputSource::input_context(s), p).unwrap().layers;
    layers.sort_unstable();
    layers
}

/// Both commands that give a legend its lists, each with `given` among its parameters.
fn calls(legend: u64, given: &Value) -> [(&'static str, Value); 2] {
    let mut add = given.clone();
    add["kind"] = json!("legend");
    let mut update = given.clone();
    update["element"] = json!(legend);
    [("layout.addElement", add), ("layout.update", update)]
}

#[test]
fn every_legend_list_binds_all_the_layers_of_a_name() {
    let (mut s, legend) = laid_out();
    // Taken while each still has a name of its own, then Cities is renamed to share one.
    let mut both = vec![binding(&s, "Rivers"), binding(&s, "Cities")];
    both.sort_unstable();
    s.run("layer.rename", &json!({"layer": "Cities", "name": "Rivers"})).unwrap();
    for given in [
        json!({"exclude": ["Rivers"]}),
        json!({"layerOrder": ["Rivers"]}),
        json!({"columnBreaks": ["Rivers"]}),
        json!({"labels": {"Rivers": "Water"}}),
        json!({"classLabels": {"Rivers": null}}),
        json!({"hiddenClasses": {"Rivers": null}}),
        json!({"patches": {"Rivers": null}}),
        json!({"exclude": ["RIVERS"]}),
        // Two lists that name them bind each once.
        json!({"exclude": ["Rivers"], "labels": {"rivers": "Water"}}),
    ] {
        for (id, p) in calls(legend, &given) {
            assert_eq!(bound(&s, id, &p), both, "{id} {p}");
        }
    }
}

#[test]
fn a_legend_list_binds_only_the_layers_of_the_names_it_gives() {
    let (mut s, legend) = laid_out();
    // A layer of the same name in another map isn't the frame's.
    let mut second = s.map().clone();
    second.name = "Second".into();
    second.renew_instance_id();
    for l in &mut second.layers {
        l.renew_instance_id();
    }
    s.project.maps.push(second);
    let one = vec![binding(&s, "Rivers")];
    for (id, p) in calls(legend, &json!({"exclude": ["Rivers"]})) {
        assert_eq!(bound(&s, id, &p), one, "{id} {p}");
    }
    for (id, p) in calls(legend, &json!({})) {
        assert_eq!(bound(&s, id, &p), Vec::new(), "{id} {p}");
    }
}

/// The legend's saved settings.
fn saved(s: &Session, legend: u64) -> Value {
    let e = s.project.layouts[0].element(legend as u32).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Legend"].clone()
}

/// A layout with two layers named `Rivers` (Cities, classed uniquely so class labels apply, renamed
/// to Rivers) and every per-layer legend setting set on `Rivers`.
fn shared_rivers() -> (Session, u64, u32, String) {
    let (mut s, legend) = laid_out();
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    s.run("layer.symbology", &json!({"layer": cities, "type": "unique", "field": "name"})).unwrap();
    let class = s.map().layer(cities).unwrap().renderer.legend()[0].label.clone();
    s.run("layer.rename", &json!({"layer": cities, "name": "Rivers"})).unwrap();
    s.run(
        "layout.update",
        &json!({
            "element": legend,
            "exclude": ["Rivers"],
            "labels": {"Rivers": "Water"},
            "classLabels": {"Rivers": {class.clone(): "Main"}},
            "layerOrder": ["Rivers", "Countries"],
            "columnBreaks": ["Rivers"],
        }),
    )
    .unwrap();
    (s, legend, cities, class)
}

#[test]
fn renaming_one_of_two_same_named_layers_copies_its_legend_settings() {
    let (mut s, legend, cities, class) = shared_rivers();
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": cities, "name": "Streams"})).unwrap();
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
    let got = saved(&s, legend);
    assert_eq!(got["exclude"], json!(["Rivers", "Streams"]));
    assert_eq!(got["labels"], json!({"Rivers": "Water", "Streams": "Water"}));
    assert_eq!(got["class_labels"], json!({"Rivers": {class.clone(): "Main"}, "Streams": {class: "Main"}}));
    assert_eq!(got["layer_order"], json!(["Rivers", "Streams", "Countries"]));
    // Column breaks open one column at the first row of a name, so copying would split the column.
    assert_eq!(got["column_breaks"], json!(["Rivers"]));
}

#[test]
fn renaming_one_of_two_same_named_layers_onto_a_third_says_what_was_lost() {
    let (mut s, legend, cities, class) = shared_rivers();
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": cities, "name": "Countries"})).unwrap();
    let notices: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert!(notices.iter().any(|t| t.contains("'Rivers', renamed 'Countries', lost its label in 1 legend(s)")), "{notices:?}");
    assert!(notices.iter().any(|t| t.contains("'Rivers', renamed 'Countries', lost its class labels in 1 legend(s)")), "{notices:?}");
    let got = saved(&s, legend);
    assert_eq!(got["exclude"], json!(["Rivers"]));
    assert_eq!(got["labels"], json!({"Rivers": "Water"}));
    assert_eq!(got["class_labels"], json!({"Rivers": {class: "Main"}}));
    assert_eq!(got["layer_order"], json!(["Rivers", "Countries"]));
    assert_eq!(got["column_breaks"], json!(["Rivers"]));
}

#[test]
fn removing_one_of_two_same_named_layers_keeps_the_legends_settings() {
    let (mut s, legend, cities, _) = shared_rivers();
    let before = saved(&s, legend);
    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer": cities})).unwrap();
    assert_eq!(saved(&s, legend), before);
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
}

#[test]
fn undoing_a_shared_name_rename_restores_the_legends_settings() {
    let (mut s, legend, cities, _) = shared_rivers();
    let before = saved(&s, legend);
    let depth = s.undo_depth();
    s.run("layer.rename", &json!({"layer": cities, "name": "Streams"})).unwrap();
    assert_eq!(s.undo_depth(), depth + 1);
    assert_ne!(saved(&s, legend), before);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(saved(&s, legend), before);
    assert_eq!(s.undo_depth(), depth);
}

#[test]
fn renaming_a_tile_layer_that_shares_a_name_copies_its_legend_settings() {
    let (mut s, legend) = laid_out();
    s.run(
        "map.addTiles",
        &json!({
            "url": "https://maps.example.org/wms/{bbox-epsg-3857}",
            "name": "Rivers",
            "overlay": true,
            "legend": "https://maps.example.org/legend.png",
        }),
    )
    .unwrap();
    s.run(
        "layout.update",
        &json!({
            "element": legend,
            "exclude": ["Rivers"],
            "labels": {"Rivers": "Water"},
            "layerOrder": ["Rivers", "Countries"],
            "columnBreaks": ["Rivers"],
        }),
    )
    .unwrap();
    let mark = s.notice_mark();
    s.run("map.setTiles", &json!({"name": "Rivers", "rename": "River tiles"})).unwrap();
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
    let got = saved(&s, legend);
    assert_eq!(got["exclude"], json!(["Rivers", "River tiles"]));
    assert_eq!(got["labels"], json!({"Rivers": "Water", "River tiles": "Water"}));
    assert_eq!(got["layer_order"], json!(["Rivers", "River tiles", "Countries"]));
    assert_eq!(got["column_breaks"], json!(["Rivers"]));
}

#[test]
fn case_only_rename_of_a_shared_name_leaves_legend_settings_and_says_nothing() {
    let (mut s, legend, cities, _) = shared_rivers();
    let before = saved(&s, legend);
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": cities, "name": "rivers"})).unwrap();
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
    assert_eq!(saved(&s, legend), before);
}

#[test]
fn copying_class_labels_past_the_limit_keeps_old_and_notifies() {
    let limit = rustgis_map::layout::MAX_LEGEND_LABELS;
    let over = limit / 2 + 100;
    let (mut s, legend, cities, _) = shared_rivers();
    let own: std::collections::BTreeMap<String, String> = (0..over).map(|i| (format!("c{i}"), format!("Label {i}"))).collect();
    let el = s.project.layouts[0].elements.iter_mut().find(|e| e.id == legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { class_labels, .. } = &mut el.kind else {
        panic!("expected legend");
    };
    class_labels.by_layer.clear();
    class_labels.by_layer.insert("Rivers".into(), own.clone());

    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": cities, "name": "Brooks"})).unwrap();

    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].loss, Some(rustgis_data::loss::LossCode::DroppedLegendSetting));
    assert!(
        notices[0].text.contains("'Rivers', renamed 'Brooks', did not get its class labels in 1 legend(s)")
            && notices[0].text.contains(&limit.to_string()),
        "{:?}",
        notices[0].text
    );
    assert!(matches!(
        &notices[0].localized,
        Some(crate::notice_text::NoticeText::Format { key, .. }) if key.contains("did not get its class labels")
    ));
    let el = s.project.layouts[0].elements.iter().find(|e| e.id == legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { class_labels, labels, .. } = &el.kind else {
        panic!("expected legend");
    };
    assert_eq!(class_labels.by_layer.get("Rivers"), Some(&own));
    assert!(!class_labels.by_layer.contains_key("Brooks"));
    // Other legend settings still copied to the new name.
    assert_eq!(labels.get("Brooks").map(String::as_str), Some("Water"));
}

#[test]
fn copying_class_labels_at_the_limit_copies_without_notice() {
    let half = rustgis_map::layout::MAX_LEGEND_LABELS / 2;
    let (mut s, legend, cities, _) = shared_rivers();
    let own: std::collections::BTreeMap<String, String> = (0..half).map(|i| (format!("c{i}"), format!("Label {i}"))).collect();
    let el = s.project.layouts[0].elements.iter_mut().find(|e| e.id == legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { class_labels, .. } = &mut el.kind else {
        panic!("expected legend");
    };
    class_labels.by_layer.clear();
    class_labels.by_layer.insert("Rivers".into(), own.clone());

    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": cities, "name": "Brooks"})).unwrap();

    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
    let el = s.project.layouts[0].elements.iter().find(|e| e.id == legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { class_labels, .. } = &el.kind else {
        panic!("expected legend");
    };
    assert_eq!(class_labels.by_layer.get("Rivers"), Some(&own));
    assert_eq!(class_labels.by_layer.get("Brooks"), Some(&own));
}

#[test]
fn copying_hidden_classes_respects_the_limit() {
    let limit = rustgis_map::layout::MAX_LEGEND_LABELS;
    let over = limit / 2 + 100;
    let (mut s, legend, cities, _) = shared_rivers();
    let own: std::collections::BTreeSet<String> = (0..over).map(|i| format!("c{i}")).collect();
    let el = s.project.layouts[0].elements.iter_mut().find(|e| e.id == legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { hidden_classes, .. } = &mut el.kind else {
        panic!("expected legend");
    };
    hidden_classes.by_layer.clear();
    hidden_classes.by_layer.insert("Rivers".into(), own.clone());

    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": cities, "name": "Brooks"})).unwrap();

    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].loss, Some(rustgis_data::loss::LossCode::DroppedLegendSetting));
    assert!(
        notices[0].text.contains("'Rivers', renamed 'Brooks', did not get its hidden classes in 1 legend(s)")
            && notices[0].text.contains(&limit.to_string()),
        "{:?}",
        notices[0].text
    );
    let el = s.project.layouts[0].elements.iter().find(|e| e.id == legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { hidden_classes, .. } = &el.kind else {
        panic!("expected legend");
    };
    assert_eq!(hidden_classes.by_layer.get("Rivers"), Some(&own));
    assert!(!hidden_classes.by_layer.contains_key("Brooks"));

    // Within the limit, hidden classes copy cleanly with no notice.
    let half = limit / 2;
    let (mut s, legend, cities, _) = shared_rivers();
    let fits: std::collections::BTreeSet<String> = (0..half).map(|i| format!("c{i}")).collect();
    let el = s.project.layouts[0].elements.iter_mut().find(|e| e.id == legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { hidden_classes, .. } = &mut el.kind else {
        panic!("expected legend");
    };
    hidden_classes.by_layer.clear();
    hidden_classes.by_layer.insert("Rivers".into(), fits.clone());

    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": cities, "name": "Brooks"})).unwrap();

    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
    let el = s.project.layouts[0].elements.iter().find(|e| e.id == legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { hidden_classes, .. } = &el.kind else {
        panic!("expected legend");
    };
    assert_eq!(hidden_classes.by_layer.get("Rivers"), Some(&fits));
    assert_eq!(hidden_classes.by_layer.get("Brooks"), Some(&fits));
}

#[test]
fn copying_patches_respects_the_limit() {
    let limit = rustgis_map::layout::MAX_LEGEND_LABELS;
    let over = limit / 2 + 100;
    let (mut s, legend, cities, _) = shared_rivers();
    let sample = rustgis_map::layout::LegendPatch { width: Some(1.0), ..Default::default() };
    let own = rustgis_map::layout::LayerPatches::Classes((0..over).map(|i| (format!("c{i}"), sample)).collect());
    let el = s.project.layouts[0].elements.iter_mut().find(|e| e.id == legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { patches, .. } = &mut el.kind else {
        panic!("expected legend");
    };
    patches.by_layer.clear();
    patches.by_layer.insert("Rivers".into(), own.clone());

    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": cities, "name": "Brooks"})).unwrap();

    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].loss, Some(rustgis_data::loss::LossCode::DroppedLegendSetting));
    assert!(
        notices[0].text.contains("'Rivers', renamed 'Brooks', did not get its patches in 1 legend(s)")
            && notices[0].text.contains(&limit.to_string()),
        "{:?}",
        notices[0].text
    );
    assert!(matches!(
        &notices[0].localized,
        Some(crate::notice_text::NoticeText::Format { key, .. }) if key.contains("did not get its patches")
    ));
    let el = s.project.layouts[0].elements.iter().find(|e| e.id == legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { patches, .. } = &el.kind else {
        panic!("expected legend");
    };
    assert_eq!(patches.by_layer.get("Rivers"), Some(&own));
    assert!(!patches.by_layer.contains_key("Brooks"));

    // Within the limit, patches copy cleanly with no notice.
    let half = limit / 2;
    let (mut s, legend, cities, _) = shared_rivers();
    let fits = rustgis_map::layout::LayerPatches::Classes((0..half).map(|i| (format!("c{i}"), sample)).collect());
    let el = s.project.layouts[0].elements.iter_mut().find(|e| e.id == legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { patches, .. } = &mut el.kind else {
        panic!("expected legend");
    };
    patches.by_layer.clear();
    patches.by_layer.insert("Rivers".into(), fits.clone());

    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": cities, "name": "Brooks"})).unwrap();

    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
    let el = s.project.layouts[0].elements.iter().find(|e| e.id == legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { patches, .. } = &el.kind else {
        panic!("expected legend");
    };
    assert_eq!(patches.by_layer.get("Rivers"), Some(&fits));
    assert_eq!(patches.by_layer.get("Brooks"), Some(&fits));
}

#[test]
fn copy_rename_onto_shared_name_leaves_layer_order_and_exclude_unchanged() {
    // layerOrder and exclude list only `Rivers`, NOT `Countries`.
    let (mut s, legend) = laid_out();
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    s.run("layer.rename", &json!({"layer": cities, "name": "Rivers"})).unwrap();
    s.run(
        "layout.update",
        &json!({
            "element": legend,
            "layerOrder": ["Rivers"],
            "exclude": ["Rivers"],
        }),
    )
    .unwrap();

    // Shared destination (`Countries` already exists): neither list inserts `Countries`.
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": cities, "name": "Countries"})).unwrap();
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
    let got = saved(&s, legend);
    assert_eq!(got["layer_order"], json!(["Rivers"]));
    assert_eq!(got["exclude"], json!(["Rivers"]));

    // New destination (`Streams` is unused): both lists insert `Streams` after `Rivers`.
    let (mut s, legend) = laid_out();
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    s.run("layer.rename", &json!({"layer": cities, "name": "Rivers"})).unwrap();
    s.run(
        "layout.update",
        &json!({
            "element": legend,
            "layerOrder": ["Rivers"],
            "exclude": ["Rivers"],
        }),
    )
    .unwrap();
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": cities, "name": "Streams"})).unwrap();
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
    let got = saved(&s, legend);
    assert_eq!(got["layer_order"], json!(["Rivers", "Streams"]));
    assert_eq!(got["exclude"], json!(["Rivers", "Streams"]));
}

#[test]
fn copying_listed_layers_respects_the_limit() {
    let limit = rustgis_map::layout::MAX_LEGEND_EXCLUDED;
    let mut full: Vec<String> = Vec::with_capacity(limit);
    full.push("Rivers".into());
    for i in 1..limit - 1 {
        full.push(format!("Layer{i}"));
    }
    full.push("Tail".into());
    assert_eq!(full.len(), limit);

    // Both `exclude` and `layer_order` at the limit: neither grows, last entry stays, one notice.
    let (mut s, legend, cities, _) = shared_rivers();
    let el = s.project.layouts[0].elements.iter_mut().find(|e| e.id == legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { exclude, layer_order, .. } = &mut el.kind else {
        panic!("expected legend");
    };
    *exclude = full.clone();
    *layer_order = full.clone();

    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": cities, "name": "Brooks"})).unwrap();

    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].loss, Some(rustgis_data::loss::LossCode::DroppedLegendSetting));
    assert!(
        notices[0].text.contains("'Rivers', renamed 'Brooks', did not get its exclusion or place in the order in 1 legend(s)")
            && notices[0].text.contains(&limit.to_string()),
        "{:?}",
        notices[0].text
    );
    assert!(matches!(
        &notices[0].localized,
        Some(crate::notice_text::NoticeText::Format { key, .. }) if key.contains("did not get its exclusion or place in the order")
    ));
    let el = s.project.layouts[0].elements.iter().find(|e| e.id == legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { exclude, layer_order, labels, .. } = &el.kind else {
        panic!("expected legend");
    };
    assert_eq!(exclude, &full);
    assert_eq!(exclude.last().map(String::as_str), Some("Tail"));
    assert_eq!(layer_order, &full);
    assert_eq!(layer_order.last().map(String::as_str), Some("Tail"));
    // Other legend settings still copied to the new name.
    assert_eq!(labels.get("Brooks").map(String::as_str), Some("Water"));

    // Only `layer_order` at the limit: `layer_order` stays unchanged, `exclude` still copies, notice fires.
    let (mut s, legend, cities, _) = shared_rivers();
    let el = s.project.layouts[0].elements.iter_mut().find(|e| e.id == legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { layer_order, .. } = &mut el.kind else {
        panic!("expected legend");
    };
    *layer_order = full.clone();

    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": cities, "name": "Brooks"})).unwrap();

    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].loss, Some(rustgis_data::loss::LossCode::DroppedLegendSetting));
    let el = s.project.layouts[0].elements.iter().find(|e| e.id == legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { exclude, layer_order, .. } = &el.kind else {
        panic!("expected legend");
    };
    assert_eq!(layer_order, &full);
    assert_eq!(exclude, &vec!["Rivers".to_string(), "Brooks".to_string()]);

    // One below the limit: both lists copy cleanly to the limit with no notice.
    let mut fits = full;
    fits.pop();
    assert_eq!(fits.len(), limit - 1);
    let (mut s, legend, cities, _) = shared_rivers();
    let el = s.project.layouts[0].elements.iter_mut().find(|e| e.id == legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { exclude, layer_order, .. } = &mut el.kind else {
        panic!("expected legend");
    };
    *exclude = fits.clone();
    *layer_order = fits;

    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": cities, "name": "Brooks"})).unwrap();

    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
    let el = s.project.layouts[0].elements.iter().find(|e| e.id == legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { exclude, layer_order, .. } = &el.kind else {
        panic!("expected legend");
    };
    assert_eq!(exclude.len(), limit);
    assert_eq!(&exclude[..2], ["Rivers", "Brooks"]);
    assert_eq!(layer_order.len(), limit);
    assert_eq!(&layer_order[..2], ["Rivers", "Brooks"]);
}

#[test]
fn copying_labels_respects_the_limit() {
    let limit = rustgis_map::layout::MAX_LEGEND_LABELS;
    let mut full: std::collections::BTreeMap<String, String> = (1..limit).map(|i| (format!("Layer{i:04}"), format!("Label {i}"))).collect();
    full.insert("Rivers".into(), "Water".into());
    assert_eq!(full.len(), limit);

    let (mut s, legend, cities, _) = shared_rivers();
    let el = s.project.layouts[0].elements.iter_mut().find(|e| e.id == legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { labels, .. } = &mut el.kind else {
        panic!("expected legend");
    };
    *labels = full.clone();

    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": cities, "name": "Brooks"})).unwrap();

    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].loss, Some(rustgis_data::loss::LossCode::DroppedLegendSetting));
    assert!(
        notices[0].text.contains("'Rivers', renamed 'Brooks', did not get its label in 1 legend(s)")
            && notices[0].text.contains(&limit.to_string()),
        "{:?}",
        notices[0].text
    );
    assert!(matches!(
        &notices[0].localized,
        Some(crate::notice_text::NoticeText::Format { key, .. }) if key.contains("did not get its label")
    ));
    let el = s.project.layouts[0].elements.iter().find(|e| e.id == legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { labels, exclude, .. } = &el.kind else {
        panic!("expected legend");
    };
    assert_eq!(labels, &full);
    assert_eq!(labels.get("Rivers").map(String::as_str), Some("Water"));
    assert!(!labels.contains_key("Brooks"));
    // Other legend settings still copied to the new name.
    assert_eq!(exclude, &vec!["Rivers".to_string(), "Brooks".to_string()]);

    // One below the limit: label copies cleanly with no notice.
    let mut fits = full;
    fits.remove("Layer0001");
    assert_eq!(fits.len(), limit - 1);
    let (mut s, legend, cities, _) = shared_rivers();
    let el = s.project.layouts[0].elements.iter_mut().find(|e| e.id == legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { labels, .. } = &mut el.kind else {
        panic!("expected legend");
    };
    *labels = fits;

    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": cities, "name": "Brooks"})).unwrap();

    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
    let el = s.project.layouts[0].elements.iter().find(|e| e.id == legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { labels, .. } = &el.kind else {
        panic!("expected legend");
    };
    assert_eq!(labels.len(), limit);
    assert_eq!(labels.get("Rivers").map(String::as_str), Some("Water"));
    assert_eq!(labels.get("Brooks").map(String::as_str), Some("Water"));
}
