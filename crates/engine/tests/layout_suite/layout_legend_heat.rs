//! A legend of a layer drawn as a heat map (#5082) or as bins, which it lists by a colour bar.

use super::*;

/// A layout with a legend of the sample, whose Cities are drawn as `shape`.
fn laid_out(shape: &str) -> (Session, u64) {
    let mut s = world();
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": shape})).unwrap();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id.into();
    (s, legend)
}

/// What the legend of Cities drawn as `shape`, which a refusal says as `drawn`, takes and refuses.
fn takes_no_class_settings_or_patch(shape: &str, drawn: &str) {
    let (mut s, legend) = laid_out(shape);
    let no_patch = format!("'Cities' is {drawn}: its colour bar takes no patch");
    let depth = s.undo_depth();
    for (given, said) in [
        (json!({"patches": {"Cities": {"fill": "#ff0000"}}}), no_patch.as_str()),
        (json!({"patches": {"cities": {"Small": {"fill": "#ff0000"}}}}), no_patch.as_str()),
        (json!({"hiddenClasses": {"Cities": ["Small"]}}), "'Cities' has no classes to leave out"),
        (json!({"classLabels": {"Cities": {"Small": "Few"}}}), "'Cities' has no classes to rename"),
    ] {
        let mut params = given.clone();
        params["element"] = json!(legend);
        let err = s.run("layout.update", &params).expect_err(said);
        assert!(err.to_string().contains(said), "{given}: {err}");
    }
    assert_eq!(s.undo_depth(), depth);
    // Taking a patch away is still taken, and the layer's name can still be changed.
    for given in [json!({"patches": {"Cities": null}}), json!({"patches": {"Cities": {}}}), json!({"labels": {"Cities": "Density"}})] {
        let mut params = given.clone();
        params["element"] = json!(legend);
        s.run("layout.update", &params).unwrap_or_else(|e| panic!("{given}: {e}"));
    }
    // With its points drawn, the patch is taken again.
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "none"})).unwrap();
    s.run("layout.update", &json!({"element": legend, "patches": {"Cities": {"fill": "#ff0000"}}})).unwrap();
}

#[test]
fn a_heat_mapped_layers_legend_takes_no_class_settings_or_patch() {
    takes_no_class_settings_or_patch("heatmap", "drawn as a heat map");
}

#[test]
fn a_binned_layers_legend_takes_no_class_settings_or_patch() {
    takes_no_class_settings_or_patch("hexagon", "aggregated into bins");
    takes_no_class_settings_or_patch("square", "aggregated into bins");
}

/// Takes away a patch the legend kept from before its layer was drawn as `shape`.
fn a_kept_patch_can_be_taken_away(shape: &str) {
    let (mut s, legend) = laid_out(shape);
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "none"})).unwrap();
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "unique", "field": "name"})).unwrap();
    let class = "Abidjan";
    let red = json!({"fill": "#ff0000"});
    let kept = |s: &Session| {
        let element = s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == legend).unwrap();
        match &element.kind {
            rustgis_map::layout::ElementKind::Legend { patches, .. } => patches.of("Cities").cloned(),
            _ => None,
        }
    };
    // With the points drawn, then as `shape`, `patches`.
    let mut taken = |given: serde_json::Value| {
        s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "none"})).unwrap();
        s.run("layout.update", &json!({"element": legend, "patches": {"Cities": {class: red}}})).unwrap();
        s.run("layer.aggregation", &json!({"layer": "Cities", "shape": shape})).unwrap();
        assert!(kept(&s).is_some());
        s.run("layout.update", &json!({"element": legend, "patches": {"Cities": given}})).unwrap_or_else(|e| panic!("{given}: {e}"));
        kept(&s)
    };
    assert_eq!(taken(json!({class: null})), None);
    // `{}` is a class's reset too, and what the Format pane sends.
    assert_eq!(taken(json!({class: {}})), None);
    // A class the legend keeps no patch for has none to take away.
    assert!(taken(json!({"No such class": null})).is_some());
    // A patch for the whole layer stays when only a class is given back its symbol.
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "none"})).unwrap();
    s.run("layout.update", &json!({"element": legend, "patches": {"Cities": red}})).unwrap();
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": shape})).unwrap();
    let whole = kept(&s);
    s.run("layout.update", &json!({"element": legend, "patches": {"Cities": {class: null}}})).unwrap();
    assert!(whole.is_some() && kept(&s) == whole);
}

#[test]
fn a_patch_kept_from_before_a_heat_map_or_bins_can_be_taken_away() {
    a_kept_patch_can_be_taken_away("heatmap");
    a_kept_patch_can_be_taken_away("hexagon");
}

/// What changing the sample's Cities to `shape` says of the settings legends keep for them.
fn said(s: &mut Session, shape: &str) -> Vec<String> {
    let mark = s.notice_mark();
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": shape})).unwrap();
    s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("layout legend")).collect()
}

/// The notice of `legends` for points `drawn` another way.
fn hidden(legends: &str, drawn: &str) -> [String; 1] {
    [format!(
        "Layer 'Cities': {legends} settings for its classes or patches, which don't show while its points are {drawn}; they apply again once the points are drawn"
    )]
}

/// A change to a heat map or bins says that what a legend keeps for the layer's classes, or its patch, no
/// longer shows (#6580), whichever setting it is.
#[test]
fn a_change_to_a_heat_map_or_bins_says_the_class_settings_that_stop_showing() {
    for given in [
        json!({"classLabels": {"Cities": {"Abidjan": "A"}}}),
        json!({"hiddenClasses": {"Cities": ["Abidjan"]}}),
        json!({"classDetails": {"Cities": {"Abidjan": {"title": "A"}}}}),
        json!({"headings": [{"text": "West", "classes": {"Cities": ["Abidjan"]}}]}),
        json!({"patches": {"Cities": {"Abidjan": {"fill": "#ff0000"}}}}),
        json!({"patches": {"Cities": {"fill": "#ff0000"}}}),
    ] {
        let (mut s, legend) = laid_out("heatmap");
        s.run("layer.symbology", &json!({"layer": "Cities", "type": "unique", "field": "name"})).unwrap();
        assert!(said(&mut s, "none").is_empty());
        // Nothing is kept for the classes yet.
        assert!(said(&mut s, "heatmap").is_empty(), "{given}");
        assert!(said(&mut s, "none").is_empty());
        let mut params = given.clone();
        params["element"] = json!(legend);
        s.run("layout.update", &params).unwrap();
        // Clusters and displaced points keep their classes in the legend.
        assert!(said(&mut s, "cluster").is_empty(), "{given}");
        assert!(said(&mut s, "displacement").is_empty(), "{given}");
        for (shape, drawn) in [("heatmap", "drawn as a heat map"), ("hexagon", "aggregated into bins"), ("square", "aggregated into bins")]
        {
            assert!(said(&mut s, "none").is_empty());
            assert_eq!(said(&mut s, shape), hidden("a layout legend keeps", drawn), "{given}");
            // They were hidden already.
            assert!(said(&mut s, shape).is_empty() && said(&mut s, "heatmap").is_empty(), "{given}");
        }
    }
}

/// Every layout's legends count, but not one that leaves the layer out, one of another map, or what is
/// kept for a class the layer no longer has.
#[test]
fn only_the_legends_that_listed_the_classes_are_counted() {
    let (mut s, legend) = laid_out("hexagon");
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "none"})).unwrap();
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "unique", "field": "name"})).unwrap();
    let hide = json!({"element": legend, "hiddenClasses": {"Cities": ["Abidjan"]}});
    s.run("layout.update", &hide).unwrap();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let second = s.project.layouts[1].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id;
    s.run("layout.update", &json!({"element": second, "patches": {"Cities": {"fill": "#ff0000"}}})).unwrap();
    let heat = "drawn as a heat map";
    assert_eq!(said(&mut s, "heatmap"), hidden("2 layout legends keep", heat));
    said(&mut s, "none");
    s.run("layout.update", &json!({"element": second, "exclude": ["Cities"]})).unwrap();
    assert_eq!(said(&mut s, "heatmap"), hidden("a layout legend keeps", heat));
    said(&mut s, "none");
    // In one symbol, no class is left that the first legend could hide.
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "single"})).unwrap();
    assert!(said(&mut s, "heatmap").is_empty());
}

/// A legend counts by what it shows: not for the rows its own settings leave out, nor in a frame whose
/// theme hides the layer.
#[test]
fn a_legend_that_showed_none_of_the_classes_is_not_counted() {
    let heat = "drawn as a heat map";
    let (mut s, legend) = laid_out("hexagon");
    said(&mut s, "none");
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "graduated", "field": "pop_max", "classes": 3})).unwrap();
    s.run("layout.update", &json!({"element": legend, "classLabels": {"Cities": {"No data": "Unknown"}}})).unwrap();
    assert!(said(&mut s, "heatmap").is_empty(), "the legend doesn't list the missing values");
    said(&mut s, "none");
    s.run("layout.update", &json!({"element": legend, "showNoData": true})).unwrap();
    assert_eq!(said(&mut s, "heatmap"), hidden("a layout legend keeps", heat));
    said(&mut s, "none");
    // The layer hidden on the map, then shown by the theme the legend's frame follows.
    s.run("map.theme.add", &json!({"name": "All"})).unwrap();
    s.run("layer.visibility", &json!({"layer": "Cities", "visible": false})).unwrap();
    assert!(said(&mut s, "heatmap").is_empty(), "the legend leaves a hidden layer out");
    said(&mut s, "none");
    let frame = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap().id;
    s.run("layout.update", &json!({"element": frame, "theme": "All"})).unwrap();
    assert_eq!(said(&mut s, "heatmap"), hidden("a layout legend keeps", heat));
}

/// Two layers of a name share a legend's settings: those the other one still shows aren't said.
#[test]
fn a_setting_another_layer_of_the_name_still_shows_is_not_said() {
    let heat = "drawn as a heat map";
    let (mut s, legend) = laid_out("hexagon");
    said(&mut s, "none");
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "unique", "field": "name"})).unwrap();
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    let mut twin = s.map().layer(cities).unwrap().clone();
    twin.id = s.map().layers.iter().map(|l| l.id).max().unwrap() + 1;
    let twin_id = twin.id;
    s.map_mut().layers.push(twin);
    let label = json!({"element": legend, "classLabels": {"Cities": {"Abidjan": "A"}}});
    s.run("layout.update", &label).unwrap();
    let change = |s: &mut Session, id: u32, shape: &str| {
        let mark = s.notice_mark();
        s.run("layer.aggregation", &json!({"layer": id, "shape": shape})).unwrap();
        s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("layout legend")).collect::<Vec<_>>()
    };
    assert!(change(&mut s, cities, "heatmap").is_empty(), "the other Cities still lists Abidjan");
    // Once that one is aggregated too, nothing shows the label.
    assert_eq!(change(&mut s, twin_id, "heatmap"), hidden("a layout legend keeps", heat));
    change(&mut s, cities, "none");
    change(&mut s, twin_id, "none");
    // In one symbol, the other lists no Abidjan: the label stops showing.
    s.run("layer.symbology", &json!({"layer": twin_id, "type": "single"})).unwrap();
    assert_eq!(change(&mut s, cities, "heatmap"), hidden("a layout legend keeps", heat));
}

/// A QGIS style that draws the points as a heat map hides the same settings as `layer.aggregation`, and
/// says so once: not for a layer that was a heat map already.
#[test]
fn a_qgis_heat_map_style_says_the_class_settings_that_stop_showing() {
    let qml = include_str!("../../../map/testdata/qgis/generated/qml/renderer-heatmapRenderer-weight-field-faded.qml");
    let (mut s, legend) = laid_out("hexagon");
    said(&mut s, "none");
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "unique", "field": "name"})).unwrap();
    let import = |s: &mut Session| {
        let mark = s.notice_mark();
        s.run("style.importQgis", &json!({"layer": "Cities", "text": qml})).unwrap();
        assert!(s.map().layer_by_name("Cities").unwrap().bins_points());
        s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("layout legend")).collect::<Vec<_>>()
    };
    assert!(import(&mut s).is_empty(), "the legend keeps nothing for the classes");
    said(&mut s, "none");
    s.run("layout.update", &json!({"element": legend, "classLabels": {"Cities": {"Abidjan": "A"}}})).unwrap();
    assert_eq!(import(&mut s), hidden("a layout legend keeps", "drawn as a heat map"));
    assert!(import(&mut s).is_empty(), "its points were hidden before");
}

/// A legend added for a layer already drawn as a heat map or bins is refused settings for its classes
/// or patches, so none can be hidden without a word.
#[test]
fn a_new_legend_takes_no_class_settings_for_a_heat_map_or_bins() {
    for shape in ["heatmap", "hexagon", "square"] {
        let (mut s, _) = laid_out(shape);
        s.run("layout.addElement", &json!({"kind": "legend"})).unwrap();
        for (given, said) in [
            (json!({"classLabels": {"Cities": {"Abidjan": "A"}}}), "'Cities' has no classes to rename"),
            (json!({"hiddenClasses": {"Cities": ["Abidjan"]}}), "'Cities' has no classes to leave out"),
            (json!({"classDetails": {"Cities": {"Abidjan": {"title": "A"}}}}), "'Cities' has no classes to give details"),
            (json!({"headings": [{"text": "West", "classes": {"Cities": ["Abidjan"]}}]}), "'Cities' has no classes"),
            (json!({"patches": {"Cities": {"Abidjan": {"fill": "#ff0000"}}}}), "its colour bar takes no patch"),
            (json!({"patches": {"Cities": {"fill": "#ff0000"}}}), "its colour bar takes no patch"),
        ] {
            let mut params = given.clone();
            params["kind"] = json!("legend");
            let err = s.run("layout.addElement", &params).unwrap_err();
            assert!(err.contains(said), "{shape}: {given}: {err}");
        }
    }
}
