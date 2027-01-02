//! The values a legend of sizes draws, chosen with `legendValues` (#3388).

use crate::common::new_session;
use rustgis_engine::project::Project;
use rustgis_engine::{Session, sample};
use serde_json::{Value, json};

fn said(s: &mut Session, cmd: &str, p: Value) -> (Value, Vec<String>) {
    let mark = s.notice_mark();
    let r = s.run(cmd, &p).unwrap();
    (r, s.notices_since(mark).iter().map(|n| n.text.clone()).collect())
}

/// The labels of the rows of a layer's legend that show sizes.
fn sizes(s: &Session, layer: &str) -> Vec<String> {
    let l = s.map().layer_by_name(layer).unwrap();
    l.with_size_legend(l.renderer.legend()).into_iter().filter(|e| e.sized).map(|e| e.label).collect()
}

fn chosen(s: &Session, layer: &str) -> Vec<f64> {
    s.map().layer_by_name(layer).unwrap().legend_values().to_vec()
}

/// `layer.symbology` and `layer.sizeBy` choose the values a Proportional Symbols legend draws, in
/// any order. Applied again on the same field they stay; null, or another field, goes back to the
/// three. One outside the range is kept, and said.
#[test]
fn a_proportional_legend_draws_the_values_chosen() {
    let mut s = new_session(sample::world_project());
    let p = json!({"layer": "Cities", "type": "proportional", "field": "pop_max", "min": 0, "max": 20e6, "legendValues": [10e6, 1e6, 5e6, 1e6]});
    let (_, notes) = said(&mut s, "layer.symbology", p);
    assert_eq!((sizes(&s, "Cities"), notes), (vec!["1.0M".to_string(), "5.0M".into(), "10.0M".into()], Vec::new()));
    let depth = s.undo_depth();
    let (r, notes) = said(&mut s, "layer.sizeBy", json!({"layer": "Cities", "legendValues": [5e6, 50e6]}));
    assert_eq!((&r["legendValues"], r["max"].as_f64(), s.undo_depth()), (&json!([5e6, 50e6]), Some(20e6), depth + 1));
    assert_eq!(
        notes,
        ["Layer 'Cities': its sizes stand for values from 0 to 20000000, so its legend draws 50000000 at the size of the nearest end"]
    );
    // Kept by a change of size, which says nothing of them again, and by the same symbology.
    let (_, notes) = said(&mut s, "layer.sizeBy", json!({"layer": "Cities", "maxSize": 30}));
    assert_eq!(notes, Vec::<String>::new());
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "proportional", "field": "pop_max"})).unwrap();
    assert_eq!(sizes(&s, "Cities"), ["5.0M", "50.0M"]);
    for bad in [json!("5"), json!(5), json!(["a"]), json!([1, null]), json!([1, 2, 3, 4, 5, 6, 7])] {
        for (cmd, mut p) in [("layer.sizeBy", json!({})), ("layer.symbology", json!({"type": "proportional", "field": "pop_max"}))] {
            p["layer"] = json!("Cities");
            p["legendValues"] = bad.clone();
            let e = s.run(cmd, &p).unwrap_err();
            assert!(e.contains("legendValues is a list of 1 to 6 numbers"), "{cmd} {bad}: {e}");
        }
    }
    assert_eq!(sizes(&s, "Cities"), ["5.0M", "50.0M"]);
    let (r, _) = said(&mut s, "layer.sizeBy", json!({"layer": "Cities", "legendValues": null}));
    assert!(r.get("legendValues").is_none(), "{r}");
    assert_eq!(sizes(&s, "Cities").len(), 3);
    s.run("layer.sizeBy", &json!({"layer": "Cities", "legendValues": [7e6]})).unwrap();
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "proportional", "field": "worldcity"})).unwrap();
    assert!(chosen(&s, "Cities").is_empty(), "another field's values start anew");
    // Graduated Colors read none, and say so.
    let (_, notes) =
        said(&mut s, "layer.symbology", json!({"layer": "Cities", "type": "graduated", "field": "pop_max", "legendValues": [1e6]}));
    assert!(notes.iter().any(|n| n.starts_with("layer.symbology ignores ") && n.contains("legendValues")), "{notes:?}");
}

/// A layer whose classes, or lines, are sized by a field chooses them too, kept while the field is.
#[test]
fn a_size_by_field_draws_the_values_chosen() {
    let mut s = new_session(sample::world_project());
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "graduated", "field": "worldcity"})).unwrap();
    let p = json!({"layer": "Cities", "field": "pop_max", "min": 0, "max": 20e6, "legendValues": [5e6, 1e6]});
    let (r, notes) = said(&mut s, "layer.sizeBy", p);
    assert_eq!((&r["legendValues"], notes), (&json!([1e6, 5e6]), Vec::new()));
    s.run("layer.sizeBy", &json!({"layer": "Cities", "maxSize": 30})).unwrap();
    assert_eq!(sizes(&s, "Cities"), ["pop_max 1.0M", "pop_max 5.0M"]);
    let (_, notes) = said(&mut s, "layer.sizeBy", json!({"layer": "Cities", "max": 2e6}));
    assert!(notes.iter().any(|n| n.ends_with("so its legend draws 5000000 at the size of the nearest end")), "{notes:?}");
    s.run("layer.sizeBy", &json!({"layer": "Cities", "field": "worldcity"})).unwrap();
    assert!(chosen(&s, "Cities").is_empty());
}

/// A field with one value gives its sizes no range, and the legend one row: the values chosen are kept
/// and said not to be drawn.
#[test]
fn values_chosen_without_a_range_are_said_not_to_be_drawn() {
    let mut s = new_session(sample::world_project());
    s.run("edit.addField", &json!({"layer": "Cities", "name": "one", "type": "double"})).unwrap();
    s.run("edit.calculateField", &json!({"layer": "Cities", "field": "one", "expression": "5"})).unwrap();
    let p = json!({"layer": "Cities", "type": "proportional", "field": "one", "legendValues": [1, 10]});
    let (_, notes) = said(&mut s, "layer.symbology", p);
    assert_eq!(notes, ["Layer 'Cities': its sizes have no range of values, so its legend doesn't draw the ones chosen"]);
    assert_eq!((sizes(&s, "Cities").len(), chosen(&s, "Cities")), (1, vec![1.0, 10.0]));
}

/// The widths of lines sized by a field draw them too, while the lines have a symbol that applies.
#[test]
fn a_width_by_field_draws_the_values_chosen() {
    let mut s = new_session(Project::from_json(include_str!("../../../../schema/fixtures/size_legend_values.rgis")).unwrap());
    let (r, notes) = said(&mut s, "layer.sizeBy", json!({"layer": "flows", "legendValues": [3]}));
    assert_eq!((&r["legendValues"], notes, sizes(&s, "flows").len()), (&json!([3.0]), Vec::new(), 1));
}

/// A saved style keeps the values, so the project that holds it requires `size-legend-values`, its
/// layer without them; applied, the layer draws them.
#[test]
fn a_saved_style_keeps_legend_values_and_requires_them() {
    let mut s = new_session(sample::world_project());
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "proportional", "field": "pop_max", "legendValues": [1e6, 5e6]})).unwrap();
    s.run("style.new", &json!({"layer": "Cities", "name": "By size"})).unwrap();
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "single"})).unwrap();
    assert!(chosen(&s, "Cities").is_empty());
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(saved["requires"].as_array().is_some_and(|r| r.contains(&json!("size-legend-values"))), "{}", saved["requires"]);
    s.run("style.apply", &json!({"layer": "Cities", "name": "By size"})).unwrap();
    assert_eq!(chosen(&s, "Cities"), [1e6, 5e6]);
}

/// The fixture's values read back as written, and the project requires `size-legend-values` for
/// either kind, so an older reader refuses it rather than listing its own and saving it so.
#[test]
fn legend_values_read_back_and_are_required() {
    let text = include_str!("../../../../schema/fixtures/size_legend_values.rgis");
    let mut project = Project::from_json(text).unwrap();
    let kept = |p: &Project| p.maps[0].layers.iter().map(|l| l.legend_values().to_vec()).collect::<Vec<_>>();
    let requires = |p: &Project| {
        let saved = serde_json::to_value(p).unwrap();
        saved["requires"].as_array().cloned().unwrap_or_default().contains(&json!("size-legend-values"))
    };
    assert_eq!(kept(&project), [vec![1e6, 5e6, 20e6], vec![2.0, 4.0]]);
    let again = Project::from_json(&serde_json::to_string(&project).unwrap()).unwrap();
    assert_eq!(kept(&again), kept(&project));
    assert!(requires(&project));
    let towns = project.maps[0].layers.remove(0);
    assert!(requires(&project), "a line layer's widths");
    project.maps[0].layers = vec![towns];
    assert!(requires(&project), "Proportional Symbols");
    let mut s = new_session(project);
    s.run("layer.sizeBy", &json!({"layer": "towns", "legendValues": []})).unwrap();
    assert!(!requires(&s.project));
}

/// A file edited by hand may choose more values than a legend draws, in any order: they read
/// smallest first and once each, and the ones left out are said, with how many and where.
#[test]
fn a_files_legend_values_are_sorted_and_the_ones_past_six_are_said() {
    let fixture: Value = serde_json::from_str(include_str!("../../../../schema/fixtures/size_legend_values.rgis")).unwrap();
    let open = |values: Value| {
        let mut file = fixture.clone();
        let layer = &mut file["maps"][0]["layers"][0];
        let own = layer["renderer"]["Proportional"]["legend_values"].as_array_mut().expect("the fixture's values");
        *own = values.as_array().unwrap().clone();
        let mut s = new_session(Project::default());
        let mark = s.notice_mark();
        s.run("project.openText", &json!({"text": file.to_string()})).unwrap();
        let said: Vec<String> =
            s.notices_since(mark).iter().map(|n| n.text.to_string()).filter(|t| t.contains("legend value(s)")).collect();
        (s.map().layers[0].legend_values().to_vec(), said)
    };
    assert_eq!(open(json!([6e6, 1e6, 5e6, 1e6, 2e6, 4e6, 3e6])), (vec![1e6, 2e6, 3e6, 4e6, 5e6, 6e6], Vec::new()));
    let (kept, said) = open(json!([8e6, 7e6, 6e6, 1e6, 5e6, 2e6, 4e6, 3e6]));
    assert_eq!(kept.len(), 8, "nothing is taken from the file");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("2 legend value(s) in 'towns' not drawn"), "{said:?}");
}

/// Sizes by a field kept unused, as under a single symbol, are said too: their legend draws them
/// again once they are used.
#[test]
fn legend_values_past_six_are_said_of_sizes_kept_unused() {
    let mut file: Value = serde_json::from_str(include_str!("../../../../schema/fixtures/size_legend_values.rgis")).unwrap();
    let layers = file["maps"][0]["layers"].as_array_mut().unwrap();
    let (single, mut by) = (layers[1]["renderer"].clone(), layers[1]["size_by"].clone());
    by["legend_values"] = json!([1, 2, 3, 4, 5, 6, 7]);
    (layers[0]["renderer"], layers[0]["size_by"]) = (single, by);
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    s.run("project.openText", &json!({"text": file.to_string()})).unwrap();
    assert!(s.map().layers[0].legend_values().is_empty(), "not in use");
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.to_string()).collect();
    assert!(said.iter().any(|t| t.contains("1 legend value(s) in 'towns' not drawn")), "{said:?}");
}
