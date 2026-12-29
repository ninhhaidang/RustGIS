//! A saved step that gives a style, a layer or a map in its text requires what the header of that
//! file would require (#3589).

use super::capabilities_inline_project::{PLACES, assert_all_need, assert_none_needs, encoded, fixtures, needs};
use super::*;
use crate::project::{ModelStep, StyleItem, layer_file_bytes, map_file_bytes, model_capabilities};
use rustgis_map::{LabelGuide, Layer};

/// The label keys of #3589, the guide line of #3763 stacking (#3779), a minimum size (#3898), an overrun (#4442), repel and its line breaks (#4528), a callout line from fields (#4558), a priority (#4826) and an underlined line (#4825): what a class is given and
/// the capability it needs.
const LABEL_KEYS: [(&str, &str); 12] = [
    ("weight", "label-weight"),
    ("clearance", "label-clearance"),
    ("duplicates", "label-duplicates"),
    ("guide", "label-guide"),
    ("stack", "label-stack"),
    ("min_size", "label-shrink"),
    ("overrun", "label-overrun"),
    ("repel", "label-repel"),
    ("repel_breaks", "label-repel-breaks"),
    ("callout_from", "label-callout-from"),
    ("priority", "label-priority"),
    ("line_style", "label-callout-line"),
];

/// A point layer whose default label class has `key` set away from what an older reader keeps, or
/// at it when `key` is `None`.
fn layer(key: Option<&str>) -> Layer {
    let mut layer = world().map().layers.iter().find(|l| !l.is_raster()).unwrap().clone();
    let class = &mut layer.labels.default;
    match key {
        Some("weight") => class.weight = 9,
        Some("clearance") => class.clearance = 4.0,
        Some("duplicates") => class.remove_duplicates = Some(20.0),
        Some("stack") => class.stack = true,
        Some("min_size") => class.min_size = Some(6.0),
        Some("overrun") => class.overrun = Some(30.0),
        Some("repel") => class.repel = Some(rustgis_map::LabelRepel::default()),
        // (On one line too.)
        Some("repel_breaks") => class.repel = Some(rustgis_map::LabelRepel { breaks: 1, ..Default::default() }),
        Some("callout_from") => class.callout_from = Some(["FROM_X".into(), "FROM_Y".into()]),
        Some("line_style") => class.line_style = rustgis_map::symbology::CalloutStyle::Underline,
        Some("priority") => class.priority = Some("pop_max".into()),
        Some("guide") => class.guide = Some(LabelGuide { layer: "Rivers".into(), field: None }),
        _ => {}
    }
    layer
}

/// The style file holding the style of `layer`, as Save Style Items writes it.
fn style_file(layer: &Layer) -> String {
    serde_json::to_string(&[style_of(layer)]).unwrap()
}

fn style_of(layer: &Layer) -> StyleItem {
    StyleItem {
        name: layer.name.clone(),
        geometry: layer.geometry_type(),
        renderer: layer.renderer.clone(),
        labels: layer.labels.clone(),
        transparency: layer.transparency,
        stroke_repairs: Default::default(),
        levels_unread: Default::default(),
    }
}

fn layer_file(layer: &Layer) -> String {
    String::from_utf8(layer_file_bytes(layer).unwrap()).unwrap()
}

fn map_of(layer: &Layer) -> rustgis_map::Map {
    let mut map = world().map().clone();
    map.layers = vec![layer.clone()];
    map.groups.clear();
    map
}

fn map_file(layer: &Layer) -> String {
    String::from_utf8(map_file_bytes(&map_of(layer)).unwrap()).unwrap()
}

fn project_file(layer: &Layer) -> String {
    let mut project = Project::default();
    project.maps = vec![map_of(layer)];
    project.saved_text(None).unwrap().0
}

fn group_file(layer: &Layer) -> String {
    json!({"format": 2, "requires": ["layer-group"],
        "groups": [{"id": 1, "name": "G", "children": [layer.id]}], "layers": [layer]})
    .to_string()
}

/// A file's text without its header, so what a step requires comes from what it holds.
fn headless(text: &str) -> String {
    let mut file: Value = serde_json::from_str(text).unwrap();
    // A group file is told apart by requiring `layer-group`, so that name stays.
    let group = file["requires"].as_array().is_some_and(|r| r.iter().any(|n| n == "layer-group"));
    if group && file.get("groups").is_some() && file.get("name").is_none() {
        file["requires"] = json!(["layer-group"]);
    } else if let Some(o) = file.as_object_mut() {
        o.remove("requires");
    }
    file.to_string()
}

fn header(text: &str) -> Vec<String> {
    let file: Value = serde_json::from_str(text).unwrap();
    let mut requires: Vec<String> = file.get("requires").map(|r| serde_json::from_value(r.clone()).unwrap()).unwrap_or_default();
    requires.sort();
    requires
}

/// Every command with every kind of file it reads.
fn inline_files(layer: &Layer) -> Vec<(&'static str, &'static str, String)> {
    vec![
        ("style.add", "style file", style_file(layer)),
        ("style.import", "layer file", layer_file(layer)),
        ("style.import", "map file", map_file(layer)),
        ("style.import", "group file", group_file(layer)),
        ("style.import", "project", project_file(layer)),
        ("layer.addLayerFile", "layer file", layer_file(layer)),
        ("layer.addLayerFile", "group file", group_file(layer)),
        ("map.import", "map file", map_file(layer)),
        ("map.import", "project", project_file(layer)),
    ]
}

/// #3589: the label keys in a style, layer, map, group or project given inline, by `text` or by
/// `data`, header or not.
#[test]
fn an_inline_item_requires_its_label_keys() {
    for (key, capability) in LABEL_KEYS {
        for (id, kind, text) in inline_files(&layer(Some(key))) {
            let text = if kind == "style file" { text } else { headless(&text) };
            for params in [json!({"text": text}), json!({"data": encoded(&text)})] {
                assert_all_need(id, params, capability);
            }
            if kind == "group file" {
                assert_all_need(id, json!({"text": text}), "layer-group");
            }
        }
    }
}

/// At what an older reader keeps, no label capability.
#[test]
fn an_inline_item_at_the_defaults_requires_no_label_key() {
    for (id, kind, text) in inline_files(&layer(None)) {
        for (place, found) in PLACES.iter().zip(needs(id, json!({"text": text}))) {
            assert!(!found.iter().any(|f| f.starts_with("label-")), "{id} of a {kind} in {place}: {found:?}");
        }
    }
}

/// Every map and layer of the fixtures: a step that gives its file without the header requires
/// exactly that header.
#[test]
fn an_inline_file_requires_what_its_header_names() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema/fixtures");
    let mut checked = 0;
    for (name, _, _) in fixtures() {
        let project = Project::from_peer_raw(&std::fs::read_to_string(dir.join(&name)).unwrap()).unwrap();
        for map in &project.maps {
            let mut files = vec![("map.import", String::from_utf8(map_file_bytes(map).unwrap()).unwrap())];
            for layer in &map.layers {
                let text = layer_file(layer);
                files.push(("layer.addLayerFile", text.clone()));
                files.push(("style.import", text));
            }
            for (id, text) in files {
                let wanted = header(&text);
                let mut found: Vec<String> =
                    model_capabilities(&[ModelStep { tool: id.into(), params: json!({"text": headless(&text)}) }], None)
                        .into_iter()
                        .map(String::from)
                        .collect();
                found.sort();
                assert_eq!(found, wanted, "{id} of {name}");
                checked += usize::from(!wanted.is_empty());
            }
        }
    }
    assert!(checked > 0, "no fixture had a map or layer with a header");
}

/// A style file requires what a project holding its styles requires.
#[test]
fn an_inline_style_file_requires_what_a_project_holding_it_requires() {
    for key in [Some("weight"), Some("clearance"), Some("duplicates"), Some("guide"), None] {
        let layer = layer(key);
        let mut project = Project::default();
        project.styles = vec![style_of(&layer)];
        let mut wanted: Vec<String> = project.required_capabilities().into_iter().map(String::from).collect();
        wanted.sort();
        for mut found in needs("style.add", json!({"text": style_file(&layer)})) {
            found.sort();
            assert_eq!(found, wanted, "{key:?}");
        }
    }
}

/// #3763: a saved style keeps its label guide line, in its default class or another one.
#[test]
fn a_saved_style_with_a_label_guide_requires_it() {
    let guided = layer(Some("guide"));
    let mut classed = layer(None);
    classed.labels.classes.push(guided.labels.default.clone());
    for layer in [guided, classed] {
        let mut project = Project::default();
        project.styles = vec![style_of(&layer)];
        assert!(header(&project.saved_text(None).unwrap().0).contains(&"label-guide".to_string()));
    }
}

/// A `path`, whose file has its own header, and a text the command doesn't read require nothing.
#[test]
fn an_inline_item_that_adds_nothing_requires_nothing() {
    let weighed = layer(Some("weight"));
    for id in ["style.add", "style.import", "layer.addLayerFile", "map.import"] {
        assert_none_needs(id, json!({"path": "x.rgislyr"}));
        assert_none_needs(id, json!({"text": "not a file"}));
    }
    assert_none_needs("style.add", json!({"text": map_file(&weighed)}));
    assert_none_needs("layer.addLayerFile", json!({"text": style_file(&weighed)}));
    assert_none_needs("map.import", json!({"text": style_file(&weighed)}));
}

/// A `data` that can't be decoded requires everything, as a template's does.
#[test]
fn an_inline_item_that_cannot_be_decoded_requires_everything() {
    for id in ["style.add", "style.import", "layer.addLayerFile", "map.import"] {
        for found in needs(id, json!({"data": "not base64!"})) {
            assert!(crate::project::CAPABILITIES.iter().all(|c| found.iter().any(|f| f == c)), "{id}: {found:?}");
        }
    }
}
