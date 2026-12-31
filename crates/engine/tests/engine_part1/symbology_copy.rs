//! `layer.copySymbology` and `layer.pasteSymbology`: one layer's symbology onto others (#4060).

use serde_json::{Value, json};

use rustgis_engine::Session;

/// The sample world with `Countries copy` and `Countries copy 2` beside Countries, each drawn as one
/// plain symbol at 40 % transparency, while Countries is graduated on its population.
fn with_copies() -> Session {
    let mut s = super::common::world();
    s.run("layer.copy", &json!({"layer": "Countries"})).unwrap();
    s.run("layer.paste", &Value::Null).unwrap();
    s.run("layer.paste", &Value::Null).unwrap();
    let copies: Vec<String> = s.map().layers.iter().filter(|l| l.name.starts_with("Countries copy")).map(|l| l.name.clone()).collect();
    assert_eq!(copies.len(), 2, "{copies:?}");
    for c in &copies {
        s.run("layer.symbology", &json!({"layer": c, "type": "single"})).unwrap();
        s.run("layer.transparency", &json!({"layer": c, "value": 40})).unwrap();
    }
    s
}

fn look(s: &Session, layer: &str) -> (String, f32) {
    let l = s.map().layer_by_name(layer).unwrap();
    (format!("{:?}", l.renderer), l.transparency)
}

fn said(s: &Session, mark: u64) -> Vec<String> {
    s.notices_since(mark).iter().map(|n| n.text.clone()).collect()
}

#[test]
fn paste_symbology_makes_two_polygon_layers_alike() {
    let mut s = with_copies();
    s.run("layer.transparency", &json!({"layer": "Countries", "value": 25})).unwrap();
    s.run("layer.fillLayers", &json!({"layer": "Countries", "fills": [{"color": "#336699"}, {"color": "#99cc33"}]})).unwrap();
    let want = look(&s, "Countries");
    assert_ne!(look(&s, "Countries copy"), want);
    let before = look(&s, "Countries copy");
    let mark = s.notice_mark();
    let r = s.run("layer.copySymbology", &json!({"layer": "Countries"})).unwrap();
    assert_eq!(r["copied"], "Countries");
    assert_eq!(said(&s, mark), ["Copied the symbology of Countries"]);
    assert_eq!(look(&s, "Countries copy"), before, "a copy changes no layer");
    let depth = s.undo_depth();
    let mark = s.notice_mark();
    s.run("layer.pasteSymbology", &json!({"layer": "Countries copy"})).unwrap();
    assert_eq!(said(&s, mark), ["Pasted the symbology of Countries onto Countries copy"]);
    assert_eq!(look(&s, "Countries copy"), want);
    let (a, b) = (s.map().layer_by_name("Countries").unwrap(), s.map().layer_by_name("Countries copy").unwrap());
    assert_eq!(a.fill_layers.len(), 2);
    assert_eq!(format!("{:?}", a.fill_layers), format!("{:?}", b.fill_layers), "its stacked fills come too");
    assert_eq!(b.name, "Countries copy");
    assert_eq!(s.undo_depth(), depth + 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(look(&s, "Countries copy"), before);
    assert!(s.map().layer_by_name("Countries copy").unwrap().fill_layers.is_empty());
}

#[test]
fn paste_symbology_goes_onto_every_picked_layer_in_one_undo_step() {
    let mut s = with_copies();
    let before = look(&s, "Countries copy");
    s.run("layer.copySymbology", &json!({"layer": "Countries"})).unwrap();
    s.run("layer.select", &json!({"layer": ["Countries copy", "Countries copy 2"]})).unwrap();
    let (depth, mark) = (s.undo_depth(), s.notice_mark());
    s.run("layer.pasteSymbology", &Value::Null).unwrap();
    assert_eq!(said(&s, mark), ["Pasted the symbology of Countries onto 2 layers"]);
    let want = look(&s, "Countries");
    assert_eq!(look(&s, "Countries copy"), want);
    assert_eq!(look(&s, "Countries copy 2"), want);
    assert_eq!(s.undo_depth(), depth + 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(look(&s, "Countries copy"), before);
    assert_eq!(look(&s, "Countries copy 2"), before);
}

#[test]
fn paste_symbology_skips_a_layer_it_cannot_draw_and_says_so() {
    let mut s = with_copies();
    s.run("layer.copySymbology", &json!({"layer": "Countries"})).unwrap();
    let (cities, lakes) = (look(&s, "Cities"), look(&s, "Lakes"));
    assert!(s.map().layer_by_name("Lakes").unwrap().dataset.field_index("pop_est").is_none());
    let mark = s.notice_mark();
    s.run("layer.pasteSymbology", &json!({"layer": ["Cities", "Lakes", "Countries copy"]})).unwrap();
    assert_eq!(look(&s, "Cities"), cities);
    assert_eq!(look(&s, "Lakes"), lakes);
    assert_eq!(look(&s, "Countries copy"), look(&s, "Countries"));
    let notes = said(&s, mark).join("\n");
    assert!(
        notes.contains("Paste Symbology: Cities is a Point layer; the symbology copied from Countries is for Polygon layers"),
        "{notes}"
    );
    assert!(notes.contains("Lakes has no field 'pop_est', which the symbology copied from Countries draws by"), "{notes}");
    assert!(notes.contains("Pasted the symbology of Countries onto Countries copy"), "{notes}");
    // Nothing it can draw: an error, and nothing changed.
    let depth = s.undo_depth();
    let err = s.run("layer.pasteSymbology", &json!({"layer": "Cities"})).unwrap_err();
    assert_eq!(err, "Cities is a Point layer; the symbology copied from Countries is for Polygon layers");
    assert_eq!(s.undo_depth(), depth);
    assert_eq!(look(&s, "Cities"), cities);
}

#[test]
fn paste_symbology_needs_a_copy_and_a_layer_to_copy_it_from() {
    let mut s = super::common::world();
    let err = s.run("layer.pasteSymbology", &json!({"layer": "Cities"})).unwrap_err();
    assert!(err.contains("copy a layer's symbology first (Layers › Copy Symbology)"), "{err}");
    let err = s.run("layer.copySymbology", &json!({"layer": "Nowhere"})).unwrap_err();
    assert!(err.contains("Nowhere"), "{err}");
    for bad in [json!({"layer": []}), json!({"layer": ["Cities", "Rivers"]}), json!({"layer": {"a": 1}}), json!({"layer": f64::INFINITY})] {
        let _ = s.run("layer.copySymbology", &bad);
    }
    s.run("layer.copySymbology", &json!({"layer": "Cities"})).unwrap();
    s.run("layer.remove", &json!({"layer": "Cities"})).unwrap();
    // The clipboard owns what it copied: the layer it came from may be gone.
    s.run("layer.pasteSymbology", &json!({"layer": "Rivers"})).unwrap_err();
    for bad in [json!({"layer": []}), json!({"layer": [{}]}), json!({"layer": [null]}), json!({"layer": ["No such layer"]})] {
        assert!(s.run("layer.pasteSymbology", &bad).is_err(), "{bad}");
    }
    // One layer listed past the limit: the planner reads a list that `layer_ids` refuses entry by entry
    // (and names the first id no layer has), so a list of layers that exist reaches the command.
    let many: Vec<Value> = (0..10_001).map(|_| json!("Rivers")).collect();
    let err = s.run("layer.pasteSymbology", &json!({"layer": many})).unwrap_err();
    assert_eq!(err, "at most 10000 layers at a time");
}

#[test]
fn a_graphics_layer_has_no_symbology_to_copy() {
    let mut s = super::common::world();
    s.run("graphics.newLayer", &json!({"name": "Notes"})).unwrap();
    let name = "Notes".to_string();
    assert!(s.map().layer_by_name(&name).unwrap().graphics);
    let err = s.run("layer.copySymbology", &json!({"layer": name})).unwrap_err();
    assert_eq!(err, format!("{name} is a graphics layer: each graphic has its own style, so it has no symbology to copy"));
}

fn with_dem(names: &[&str]) -> Session {
    let mut s = super::common::world();
    for name in names {
        s.run("layer.addDataBytes", &json!({"fileName": format!("{name}.tif"), "data": super::symbology_dem::dem_b64()})).unwrap();
    }
    s
}

fn raster_look(s: &Session, layer: &str) -> String {
    let l = s.map().layer_by_name(layer).unwrap();
    format!("{:?} {}", l.raster.as_ref().unwrap().style, l.transparency)
}

#[test]
fn paste_symbology_between_rasters() {
    let mut s = with_dem(&["a", "b"]);
    s.run("raster.symbology", &json!({"layer": "a", "type": "stretch", "ramp": "viridis"})).unwrap();
    s.run("raster.enhance", &json!({"layer": "a", "brightness": 20, "contrast": 10, "gamma": 1.5})).unwrap();
    s.run("layer.transparency", &json!({"layer": "a", "value": 30})).unwrap();
    assert_ne!(raster_look(&s, "a"), raster_look(&s, "b"));
    s.run("layer.copySymbology", &json!({"layer": "a"})).unwrap();
    s.run("layer.pasteSymbology", &json!({"layer": "b"})).unwrap();
    assert_eq!(raster_look(&s, "a"), raster_look(&s, "b"));
    // A raster's symbology isn't a feature layer's, either way.
    let cities = look(&s, "Cities");
    let err = s.run("layer.pasteSymbology", &json!({"layer": "Cities"})).unwrap_err();
    assert_eq!(err, "Cities is a feature layer; the symbology copied from a is for rasters");
    assert_eq!(look(&s, "Cities"), cities);
    s.run("layer.copySymbology", &json!({"layer": "Cities"})).unwrap();
    let err = s.run("layer.pasteSymbology", &json!({"layer": "b"})).unwrap_err();
    assert_eq!(err, "b is a raster; the symbology copied from Cities is for feature layers");
}

#[test]
fn raster_symbology_that_needs_more_bands_or_a_colour_table_is_refused() {
    let mut s = with_dem(&["a", "b"]);
    // A raster with no palette is drawn through a ramp: take a Colormap and an RGB from a layer that has them.
    let colour = |s: &mut Session, style: rustgis_map::RasterRenderer| {
        let l = s.map().layer_by_name("a").unwrap().id;
        s.map_mut().layer_mut(l).unwrap().raster.as_mut().unwrap().style.renderer = style;
        s.run("layer.copySymbology", &json!({"layer": "a"})).unwrap();
    };
    let before = raster_look(&s, "b");
    colour(&mut s, rustgis_map::RasterRenderer::Rgb { red: 0, green: 1, blue: 2 });
    let err = s.run("layer.pasteSymbology", &json!({"layer": "b"})).unwrap_err();
    assert_eq!(err, "b has 1 band(s); the symbology copied from a draws band 3");
    colour(&mut s, rustgis_map::RasterRenderer::Colormap { class_labels: Default::default(), class_colors: Default::default() });
    let err = s.run("layer.pasteSymbology", &json!({"layer": "b"})).unwrap_err();
    assert_eq!(err, "b has no colour table, which the symbology copied from a draws with");
    assert_eq!(raster_look(&s, "b"), before);
}

#[test]
fn values_in_the_copied_rasters_units_are_kept_and_said() {
    let mut s = with_dem(&["a", "b", "c"]);
    let set = |s: &mut Session, name: &str, f: &dyn Fn(&mut rustgis_map::RasterStyle)| {
        let id = s.map().layer_by_name(name).unwrap().id;
        f(&mut s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().style);
    };
    let paste = |s: &mut Session, from: &str, to: Value| {
        s.run("layer.copySymbology", &json!({"layer": from})).unwrap();
        let mark = s.notice_mark();
        s.run("layer.pasteSymbology", &json!({"layer": to})).unwrap();
        said(s, mark)
    };
    let units = |notes: &[String]| notes.iter().filter(|n| n.contains("are in the units of")).cloned().collect::<Vec<_>>();
    // Nothing set to values: nothing to say.
    set(&mut s, "a", &|st| st.stretch = rustgis_map::Stretch::MinMax);
    assert!(units(&paste(&mut s, "a", json!("b"))).is_empty());
    // A custom stretch is kept as set on the layers it goes to, and said once for them all.
    set(&mut s, "a", &|st| st.stretch = rustgis_map::Stretch::Custom { min: 210.0, max: 290.0, bands: None });
    let notes = paste(&mut s, "a", json!(["b", "c"]));
    assert_eq!(
        units(&notes),
        ["Paste Symbology: the copied stretch limits are in the units of a and are kept as set on b, c"],
        "{notes:?}"
    );
    let kept = s.map().layer_by_name("c").unwrap().raster.as_ref().unwrap().style.stretch;
    assert_eq!(kept, rustgis_map::Stretch::Custom { min: 210.0, max: 290.0, bands: None });
    // Pasted on the layer it came from: its own units.
    assert!(units(&paste(&mut s, "a", json!("a"))).is_empty());
    // Hidden values are in those units too.
    set(&mut s, "a", &|st| {
        st.stretch = rustgis_map::Stretch::MinMax;
        st.mask.values = vec![400.0];
    });
    let notes = paste(&mut s, "a", json!("b"));
    assert_eq!(units(&notes), ["Paste Symbology: the copied hidden values are in the units of a and are kept as set on b"], "{notes:?}");
}

#[test]
fn label_moves_the_symbology_cant_carry_are_said_once_with_their_count() {
    let mut s = super::common::world();
    s.run("layer.copy", &json!({"layer": "Cities"})).unwrap();
    s.run("layer.paste", &Value::Null).unwrap();
    s.run("layer.paste", &Value::Null).unwrap();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let feature = s.map().layer(id).unwrap().dataset.features.iter().next().unwrap().id;
    s.run("labels.move", &json!({"layer": id, "feature": feature, "to": [1, 1]})).unwrap();
    s.run("layer.copySymbology", &json!({"layer": "Cities"})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.pasteSymbology", &json!({"layer": ["Cities copy", "Cities copy 2"]})).unwrap();
    let moves: Vec<String> = said(&s, mark).into_iter().filter(|n| n.contains("label move(s)")).collect();
    assert_eq!(
        moves,
        ["1 saved label move(s) in the symbology copied from Cities not applied: they name the features of the layer it was copied from"]
    );
    // Cities' own symbology has no move to leave out: nothing is said.
    let mark = s.notice_mark();
    s.run("layer.copySymbology", &json!({"layer": "Cities copy"})).unwrap();
    s.run("layer.pasteSymbology", &json!({"layer": "Cities copy 2"})).unwrap();
    assert!(said(&s, mark).iter().all(|n| !n.contains("label move(s)")));
}

#[test]
fn many_layers_that_cant_take_the_symbology_are_listed_in_part() {
    let mut s = with_copies();
    s.run("layer.copySymbology", &json!({"layer": "Countries"})).unwrap();
    // A point layer, twelve times: each refusal names its layer, the notice names ten and counts the rest.
    let mut names = Vec::new();
    for i in 0..12 {
        let name = format!("Cities {i}");
        s.run("layer.copy", &json!({"layer": "Cities"})).unwrap();
        s.run("layer.paste", &Value::Null).unwrap();
        let id = s.map().layer_by_name("Cities copy").unwrap().id;
        s.run("layer.rename", &json!({"layer": id, "name": name})).unwrap();
        names.push(name);
    }
    let mut targets = names.clone();
    targets.push("Countries copy".into());
    let mark = s.notice_mark();
    s.run("layer.pasteSymbology", &json!({"layer": targets})).unwrap();
    let notes = said(&s, mark);
    let refusals = notes.iter().find(|n| n.starts_with("Paste Symbology: Cities")).expect("the refusals are said");
    assert_eq!(refusals.matches("is a Point layer").count(), 10, "{refusals}");
    assert!(refusals.ends_with("; and 2 more"), "{refusals}");
    // Refused wholly, the error is as short.
    let err = s.run("layer.pasteSymbology", &json!({"layer": names})).unwrap_err();
    assert_eq!(err.matches("is a Point layer").count(), 10, "{err}");
    assert!(err.ends_with("; and 2 more"), "{err}");
}

/// The error of pasting what `layer` holds onto `target`, which can't draw it, with nothing changed.
fn refused(s: &mut Session, layer: &str, target: &str) -> String {
    s.run("layer.copySymbology", &json!({"layer": layer})).unwrap();
    let before = look(s, target);
    let err = s.run("layer.pasteSymbology", &json!({"layer": target})).unwrap_err();
    assert_eq!(look(s, target), before, "{err}");
    err
}

#[test]
fn symbology_drawn_by_an_expression_or_an_angle_needs_what_it_reads() {
    let mut s = super::common::world();
    assert!(s.map().layer_by_name("Lakes").unwrap().dataset.field_index("pop_est").is_none());
    // Unique Values by an expression, which Renderer::field() doesn't name.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "expression": "pop_est > 10000000"})).unwrap();
    let err = refused(&mut s, "Countries", "Lakes");
    // The field the expression reads, which the target lacks.
    assert_eq!(err, "Lakes has no field 'pop_est', which the symbology copied from Countries draws by");
    // A symbol-by expression.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "single"})).unwrap();
    s.run("layer.symbolBy", &json!({"layer": "Countries", "fill": "case when pop_est > 1e7 then '#ff0000' else '#00ff00' end"})).unwrap();
    let err = refused(&mut s, "Countries", "Lakes");
    // The field the expression reads, which the target lacks.
    assert_eq!(err, "Lakes has no field 'pop_est', which the symbology copied from Countries draws by");
    // Beside the field a marker's angle is read from.
    s.run("layer.template", &json!({"template": "points", "name": "Target"})).unwrap();
    assert!(s.map().layer_by_name("Target").unwrap().dataset.field_index("pop_max").is_none());
    s.run("layer.markerRotation", &json!({"layer": "Cities", "field": "pop_max"})).unwrap();
    let err = refused(&mut s, "Cities", "Target");
    assert_eq!(err, "Target has no field 'pop_max', which the symbology copied from Cities draws by");
    // A target that has what they read takes them.
    s.run("layer.copy", &json!({"layer": "Countries"})).unwrap();
    s.run("layer.paste", &Value::Null).unwrap();
    s.run("layer.copySymbology", &json!({"layer": "Countries"})).unwrap();
    s.run("layer.pasteSymbology", &json!({"layer": "Countries copy"})).unwrap();
}

#[test]
fn the_source_is_the_layer_copied_not_the_name_it_had() {
    let mut s = with_dem(&["a", "b"]);
    let id = s.map().layer_by_name("a").unwrap().id;
    let id_b = s.map().layer_by_name("b").unwrap().id;
    for l in [id, id_b] {
        s.map_mut().layer_mut(l).unwrap().raster.as_mut().unwrap().style.stretch =
            rustgis_map::Stretch::Custom { min: 210.0, max: 290.0, bands: None };
    }
    s.run("layer.copySymbology", &json!({"layer": "a"})).unwrap();
    let units = |s: &Session, mark| said(s, mark).into_iter().filter(|n| n.contains("are in the units of")).count();
    // The layer renamed, and pasted on itself: its own units.
    s.run("layer.rename", &json!({"layer": id, "name": "Renamed"})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.pasteSymbology", &json!({"layer": "Renamed"})).unwrap();
    assert_eq!(units(&s, mark), 0);
    // Another layer that took the name it had: not its units.
    s.run("layer.rename", &json!({"layer": id_b, "name": "a"})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.pasteSymbology", &json!({"layer": "a"})).unwrap();
    assert_eq!(units(&s, mark), 1);
}

#[test]
fn label_moves_dropped_with_a_class_are_a_coded_loss() {
    use rustgis_data::loss::LossCode;
    let mut s = super::common::world();
    s.run("layer.copy", &json!({"layer": "Cities"})).unwrap();
    s.run("layer.paste", &Value::Null).unwrap();
    let target = s.map().layer_by_name("Cities copy").unwrap().id;
    let feature = s.map().layer(target).unwrap().dataset.features.iter().next().unwrap().id;
    // A label class of the target's own with a moved label, which the copied labels don't have.
    s.run("labels.class.add", &json!({"layer": target, "name": "Big", "where": "true"})).unwrap();
    s.run("labels.move", &json!({"layer": target, "feature": feature, "class": "Big", "to": [1, 1]})).unwrap();
    s.run("layer.copySymbology", &json!({"layer": "Cities"})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.pasteSymbology", &json!({"layer": target})).unwrap();
    let coded: Vec<_> =
        s.notices_since(mark).iter().filter(|n| n.text.contains("label move(s) dropped")).filter_map(|n| n.loss()).collect();
    assert_eq!(coded, [LossCode::DroppedLabelMove]);
}

#[test]
fn hidden_fills_the_paste_replaces_are_said() {
    let mut s = with_copies();
    s.run("layer.noFill", &json!({"layer": "Countries copy"})).unwrap();
    assert!(s.map().layer_by_name("Countries copy").unwrap().hidden_fills.is_some());
    s.run("layer.copySymbology", &json!({"layer": "Countries"})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.pasteSymbology", &json!({"layer": ["Countries copy", "Countries copy 2"]})).unwrap();
    let notes = said(&s, mark);
    let hidden: Vec<_> = notes.iter().filter(|n| n.contains("hidden by No Fill")).collect();
    assert_eq!(hidden.len(), 1, "{notes:?}");
    assert!(hidden[0].contains("on Countries copy,"), "{notes:?}");
    let coded = s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedHiddenFill)).count();
    assert_eq!(coded, 1);
    // Nothing hidden: nothing said.
    let mark = s.notice_mark();
    s.run("layer.pasteSymbology", &json!({"layer": "Countries copy 2"})).unwrap();
    assert!(said(&s, mark).iter().all(|n| !n.contains("hidden by No Fill")));
}

#[test]
fn pasted_back_on_its_own_layer_its_moves_go_unsaid() {
    let mut s = super::common::world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let feature = s.map().layer(id).unwrap().dataset.features.iter().next().unwrap().id;
    s.run("labels.move", &json!({"layer": id, "feature": feature, "to": [1, 1]})).unwrap();
    s.run("layer.copySymbology", &json!({"layer": "Cities"})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.pasteSymbology", &json!({"layer": "Cities"})).unwrap();
    assert!(said(&s, mark).iter().all(|n| !n.contains("label move(s)")), "{:?}", said(&s, mark));
}

#[test]
fn a_text_field_for_a_graduated_renderer_is_refused() {
    let mut s = with_copies();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "graduated", "field": "pop_est"})).unwrap();
    s.run("edit.deleteField", &json!({"layer": "Countries copy", "field": "pop_est"})).unwrap();
    s.run("edit.addField", &json!({"layer": "Countries copy", "name": "pop_est", "type": "text"})).unwrap();
    s.run("layer.copySymbology", &json!({"layer": "Countries"})).unwrap();
    let before = look(&s, "Countries copy");
    let err = s.run("layer.pasteSymbology", &json!({"layer": "Countries copy"})).unwrap_err();
    assert!(err.starts_with("Countries copy's field 'pop_est' is Text; the symbology copied from Countries reads it as "), "{err}");
    assert_eq!(look(&s, "Countries copy"), before);
}

#[test]
fn a_layer_the_copied_labels_cant_read_is_refused() {
    let mut s = with_copies();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "single"})).unwrap();
    s.run("labels.class.add", &json!({"layer": "Countries", "name": "Big", "where": "pop_est > 100000000"})).unwrap();
    s.run("layer.copySymbology", &json!({"layer": "Countries"})).unwrap();
    let lakes = look(&s, "Lakes");
    let err = s.run("layer.pasteSymbology", &json!({"layer": "Lakes"})).unwrap_err();
    // The field the expression reads, which the target lacks.
    assert_eq!(err, "Lakes has no field 'pop_est', which the symbology copied from Countries draws by");
    assert_eq!(look(&s, "Lakes"), lakes);
}

#[test]
fn a_text_field_for_a_copied_size_is_refused() {
    let mut s = super::common::world();
    s.run("layer.copy", &json!({"layer": "Cities"})).unwrap();
    s.run("layer.paste", &Value::Null).unwrap();
    s.run("edit.deleteField", &json!({"layer": "Cities copy", "field": "pop_max"})).unwrap();
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "unique", "field": "name"})).unwrap();
    s.run("layer.sizeBy", &json!({"layer": "Cities", "field": "pop_max"})).unwrap();
    s.run("edit.addField", &json!({"layer": "Cities copy", "name": "pop_max", "type": "text"})).unwrap();
    s.run("layer.copySymbology", &json!({"layer": "Cities"})).unwrap();
    let before = format!("{:?}", s.map().layer_by_name("Cities copy").unwrap().size_by);
    let err = s.run("layer.pasteSymbology", &json!({"layer": "Cities copy"})).unwrap_err();
    assert!(err.starts_with("Cities copy's field 'pop_max' is Text; the symbology copied from Cities reads it as "), "{err}");
    assert_eq!(format!("{:?}", s.map().layer_by_name("Cities copy").unwrap().size_by), before);
}

#[test]
fn the_copied_label_fields_are_pasted_as_they_are() {
    let mut s = super::common::world();
    s.run("layer.copy", &json!({"layer": "Cities"})).unwrap();
    s.run("layer.paste", &Value::Null).unwrap();
    // Labels on with no field label nothing: pasted, they stay so, not on the target's own field.
    let id = s.map().layer_by_name("Cities").unwrap().id;
    s.run("labels.enable", &json!({"layer": id, "on": true})).unwrap();
    s.map_mut().layer_mut(id).unwrap().labels.default.field.clear();
    s.run("layer.copySymbology", &json!({"layer": id})).unwrap();
    s.run("layer.pasteSymbology", &json!({"layer": "Cities copy"})).unwrap();
    let l = s.map().layer_by_name("Cities copy").unwrap();
    assert!(l.labels.enabled);
    assert_eq!(l.labels.default.field, "");
}

#[test]
fn a_text_field_a_copied_expression_reads_as_a_number_is_refused() {
    let mut s = super::common::world();
    s.run("layer.copy", &json!({"layer": "Cities"})).unwrap();
    s.run("layer.paste", &Value::Null).unwrap();
    s.run("edit.deleteField", &json!({"layer": "Cities copy", "field": "pop_max"})).unwrap();
    s.run("edit.addField", &json!({"layer": "Cities copy", "name": "pop_max", "type": "text"})).unwrap();
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "single"})).unwrap();
    s.run("layer.symbolBy", &json!({"layer": "Cities", "size": "pop_max"})).unwrap();
    s.run("layer.copySymbology", &json!({"layer": "Cities"})).unwrap();
    let err = s.run("layer.pasteSymbology", &json!({"layer": "Cities copy"})).unwrap_err();
    assert!(err.starts_with("Cities copy's field 'pop_max' is Text; the symbology copied from Cities reads it as "), "{err}");
    assert!(s.map().layer_by_name("Cities copy").unwrap().symbol_by.is_empty());
}

#[test]
fn paste_symbology_merges_features_as_the_copied_layer_does() {
    let mut s = with_copies();
    s.run("layer.mergeFeatures", &json!({"layer": "Countries copy", "on": true})).unwrap();
    s.run("layer.copySymbology", &json!({"layer": "Countries copy"})).unwrap();
    s.run("layer.pasteSymbology", &json!({"layer": "Countries copy 2"})).unwrap();
    assert!(s.map().layer_by_name("Countries copy 2").unwrap().merged, "merged onto a layer that wasn't");
    s.run("layer.copySymbology", &json!({"layer": "Countries"})).unwrap();
    s.run("layer.pasteSymbology", &json!({"layer": "Countries copy 2"})).unwrap();
    assert!(!s.map().layer_by_name("Countries copy 2").unwrap().merged, "apart again from a layer drawn apart");
}

#[test]
fn paste_symbology_fills_outside_polygons_as_the_copied_layer_does() {
    let mut s = with_copies();
    s.run("layer.invertPolygons", &json!({"layer": "Countries copy", "on": true})).unwrap();
    s.run("layer.copySymbology", &json!({"layer": "Countries copy"})).unwrap();
    s.run("layer.pasteSymbology", &json!({"layer": "Countries copy 2"})).unwrap();
    assert!(s.map().layer_by_name("Countries copy 2").unwrap().inverted, "filled outside on a layer that wasn't");
    s.run("layer.copySymbology", &json!({"layer": "Countries"})).unwrap();
    s.run("layer.pasteSymbology", &json!({"layer": "Countries copy 2"})).unwrap();
    assert!(!s.map().layer_by_name("Countries copy 2").unwrap().inverted, "filled inside again");
}
