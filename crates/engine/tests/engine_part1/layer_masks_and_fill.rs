//! Polygon masks, fill visibility, and multiple-layer edits.

use crate::common::layer_fixtures::{grid_fgb, no_fill_layer, with_streamed};
use crate::common::{new_session, world};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// Removing the polygon layer a feature or raster layer is masked by takes the mask off and says
/// so once; undo brings the layer and mask back. A same-named polygon left behind keeps another
/// layer's mask, but cannot keep a mask when the renderer's first same-named polygon becomes the
/// masked layer itself. Removing an unrelated duplicate never clears an already self-resolving mask.
#[test]
fn removing_a_layers_polygon_mask_takes_its_mask_off_and_says_so() {
    let mut s = world();
    s.run("layer.mask", &json!({"layer": "Cities", "mask": "Lakes"})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer": "Lakes"})).unwrap();
    let notices: Vec<_> = s
        .notices_since(mark)
        .iter()
        .filter(|notice| notice.loss() == Some(rustgis_data::loss::LossCode::DroppedMask))
        .map(|notice| notice.text.clone())
        .collect();
    assert_eq!(notices, ["1 feature or raster layer(s) lost their mask when layer 'Lakes' was removed: 'Cities'; they draw whole"]);
    assert_eq!(s.map().layer_by_name("Cities").unwrap().mask, None);
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.map().layer_by_name("Lakes").is_some());
    assert_eq!(s.map().layer_by_name("Cities").unwrap().mask.as_deref(), Some("Lakes"));

    let first = s.map().layer_by_name("Lakes").unwrap().id;
    s.run("layer.copy", &json!({"layer": first})).unwrap();
    s.run("layer.paste", &Value::Null).unwrap();
    let copy = s.map().layer_by_name("Lakes copy").unwrap().id;
    s.run("layer.mask", &json!({"layer": copy, "mask": "Lakes"})).unwrap();
    s.run("layer.move", &json!({"layer": first, "to": 0})).unwrap();
    s.run("layer.rename", &json!({"layer": copy, "name": "Lakes"})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer": first})).unwrap();
    assert_eq!(s.map().layer_by_name("Cities").unwrap().mask.as_deref(), Some("Lakes"));
    assert_eq!(s.map().layer(copy).unwrap().mask, None);
    let notices: Vec<_> = s
        .notices_since(mark)
        .iter()
        .filter(|notice| notice.loss() == Some(rustgis_data::loss::LossCode::DroppedMask))
        .map(|notice| notice.text.clone())
        .collect();
    assert_eq!(notices, ["1 feature or raster layer(s) lost their mask when layer 'Lakes' was removed: 'Lakes'; they draw whole"]);

    // When `removed` is first, removing it makes `target` resolve to itself even though `remaining`
    // survives below it, so `target` loses its mask.
    let mut ordered = world();
    let target = ordered.map().layer_by_name("Lakes").unwrap().id;
    ordered.run("layer.copy", &json!({"layer": target})).unwrap();
    ordered.run("layer.paste", &Value::Null).unwrap();
    let removed = ordered.map().layer_by_name("Lakes copy").unwrap().id;
    ordered.run("layer.rename", &json!({"layer": removed, "name": "Mask one"})).unwrap();
    ordered.run("layer.copy", &json!({"layer": target})).unwrap();
    ordered.run("layer.paste", &Value::Null).unwrap();
    let remaining = ordered.map().layer_by_name("Lakes copy").unwrap().id;
    ordered.run("layer.rename", &json!({"layer": remaining, "name": "Mask two"})).unwrap();
    ordered.run("layer.rename", &json!({"layer": target, "name": "Target"})).unwrap();
    ordered.run("layer.rename", &json!({"layer": removed, "name": "Lakes"})).unwrap();
    ordered.run("layer.rename", &json!({"layer": remaining, "name": "Lakes"})).unwrap();
    ordered.run("layer.mask", &json!({"layer": target, "mask": "Lakes"})).unwrap();
    ordered.run("layer.move", &json!({"layer": target, "to": 0})).unwrap();
    ordered.run("layer.move", &json!({"layer": removed, "to": 0})).unwrap();
    ordered.run("layer.rename", &json!({"layer": target, "name": "Lakes"})).unwrap();
    assert_eq!(
        ordered.map().layers.iter().filter(|layer| layer.name == "Lakes").map(|layer| layer.id).collect::<Vec<_>>(),
        [removed, target, remaining]
    );
    let mark = ordered.notice_mark();
    ordered.run("layer.remove", &json!({"layer": removed})).unwrap();
    assert_eq!(ordered.map().layer(target).unwrap().mask, None);
    let notices: Vec<_> = ordered
        .notices_since(mark)
        .iter()
        .filter(|notice| notice.loss() == Some(rustgis_data::loss::LossCode::DroppedMask))
        .map(|notice| notice.text.clone())
        .collect();
    assert_eq!(notices, ["1 feature or raster layer(s) lost their mask when layer 'Lakes' was removed: 'Lakes'; they draw whole"]);

    // When `target` already resolves to itself ahead of `remaining` and `removed`, removing
    // `removed` does not change `target`'s mask and emits no DroppedMask notice.
    let mut self_first = world();
    let target = self_first.map().layer_by_name("Lakes").unwrap().id;
    self_first.run("layer.copy", &json!({"layer": target})).unwrap();
    self_first.run("layer.paste", &Value::Null).unwrap();
    let removed = self_first.map().layer_by_name("Lakes copy").unwrap().id;
    self_first.run("layer.rename", &json!({"layer": removed, "name": "Mask one"})).unwrap();
    self_first.run("layer.copy", &json!({"layer": target})).unwrap();
    self_first.run("layer.paste", &Value::Null).unwrap();
    let remaining = self_first.map().layer_by_name("Lakes copy").unwrap().id;
    self_first.run("layer.rename", &json!({"layer": remaining, "name": "Mask two"})).unwrap();
    self_first.run("layer.rename", &json!({"layer": target, "name": "Target"})).unwrap();
    self_first.run("layer.rename", &json!({"layer": removed, "name": "Lakes"})).unwrap();
    self_first.run("layer.rename", &json!({"layer": remaining, "name": "Lakes"})).unwrap();
    self_first.run("layer.mask", &json!({"layer": target, "mask": "Lakes"})).unwrap();
    self_first.run("layer.move", &json!({"layer": target, "to": 0})).unwrap();
    self_first.run("layer.rename", &json!({"layer": target, "name": "Lakes"})).unwrap();
    assert_eq!(
        self_first.map().layers.iter().filter(|layer| layer.name == "Lakes").map(|layer| layer.id).collect::<Vec<_>>(),
        [target, remaining, removed]
    );
    let mark = self_first.notice_mark();
    self_first.run("layer.remove", &json!({"layer": removed})).unwrap();
    assert_eq!(self_first.map().layer(target).unwrap().mask.as_deref(), Some("Lakes"));
    let notices: Vec<_> = self_first
        .notices_since(mark)
        .iter()
        .filter(|notice| notice.loss() == Some(rustgis_data::loss::LossCode::DroppedMask))
        .map(|notice| notice.text.clone())
        .collect();
    assert_eq!(notices, Vec::<String>::new());
}

/// Removing a group containing several polygon mask layers clears every surviving layer's mask
/// with one notice naming both removed layers; undo restores the group, layers and masks.
#[test]
fn removing_a_group_of_polygon_masks_takes_their_masks_off_once() {
    let mut s = world();
    s.run("layer.mask", &json!({"layer": "Cities", "mask": "Lakes"})).unwrap();
    s.run("layer.mask", &json!({"layer": "Rivers", "mask": "Countries"})).unwrap();
    s.run("group.add", &json!({"name": "Masks", "layers": ["Lakes", "Countries"]})).unwrap();
    let mark = s.notice_mark();
    s.run("group.remove", &json!({"group": "Masks"})).unwrap();
    let notices: Vec<_> = s
        .notices_since(mark)
        .iter()
        .filter(|notice| notice.loss() == Some(rustgis_data::loss::LossCode::DroppedMask))
        .map(|notice| notice.text.clone())
        .collect();
    assert_eq!(
        notices,
        ["2 feature or raster layer(s) lost their mask when layers 'Lakes', 'Countries' were removed: 'Cities', 'Rivers'; they draw whole"]
    );
    assert_eq!(
        (s.map().layer_by_name("Cities").unwrap().mask.clone(), s.map().layer_by_name("Rivers").unwrap().mask.clone()),
        (None, None)
    );
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.map().groups.iter().any(|group| group.name == "Masks"));
    assert!(s.map().layer_by_name("Lakes").is_some());
    assert!(s.map().layer_by_name("Countries").is_some());
    assert_eq!(s.map().layer_by_name("Cities").unwrap().mask.as_deref(), Some("Lakes"));
    assert_eq!(s.map().layer_by_name("Rivers").unwrap().mask.as_deref(), Some("Countries"));
}

/// No Fill again while it is on changes nothing, so it is no step: redo, undo and the saved state
/// are left as they were.
#[test]
fn no_fill_again_is_no_step_to_undo() {
    let (mut s, id) = no_fill_layer(new_session(Project::default()), false);
    s.run("layer.noFill", &Value::Null).unwrap();
    s.run("layer.outline", &json!({"color": "#112233"})).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    let (undo, redo, dirty) = (s.undo_depth(), s.redo_labels().count(), s.dirty());
    assert_eq!(redo, 1);
    s.run("layer.noFill", &Value::Null).unwrap();
    assert_eq!((s.undo_depth(), s.redo_labels().count(), s.dirty()), (undo, redo, dirty));
    assert!(s.map().layer(id).unwrap().no_fill.is_some());
}

/// Restore Fill naming a layer without No Fill, while the active layer has it, is refused (the
/// condition checks the named layer) and changes nothing: no step to undo, redo kept.
#[test]
fn restore_fill_on_a_layer_without_no_fill_is_no_step_to_undo() {
    use rustgis_data::{Dataset, GeometryType};
    let (mut s, id) = no_fill_layer(new_session(Project::default()), false);
    s.run("layer.noFill", &Value::Null).unwrap();
    let other = s.map_mut().add_dataset(Dataset::new("other", GeometryType::Polygon, Vec::new()));
    let (undo, redo, dirty) = (s.undo_depth(), s.redo_labels().count(), s.dirty());
    let refused = s.run("layer.restoreFill", &json!({"layer": other}));
    assert!(refused.is_err_and(|e| e.contains("No Fill isn't on")), "the named layer has no No Fill");
    assert_eq!((s.undo_depth(), s.redo_labels().count(), s.dirty()), (undo, redo, dirty));
    assert!(s.map().layer(id).unwrap().no_fill.is_some());
}

/// No Fill on again hides what was shown since, on both paths, as one undo step; Restore Fill then
/// shows it as it was shown.
#[test]
fn no_fill_again_hides_what_was_shown_since() {
    use rustgis_map::symbology::ClassRef;
    // Symbols: a class's colour with an opacity, chosen while No Fill is on, shows that class.
    let (mut s, id) = no_fill_layer(new_session(Project::default()), false);
    s.run("layer.noFill", &Value::Null).unwrap();
    s.run("layer.classStyle", &json!({"value": "a", "color": "#11223380"})).unwrap();
    let alphas = |s: &Session| {
        let mut out = Vec::new();
        s.map().layer(id).unwrap().renderer.clone().map_symbols(|sym| out.push(sym.fill.a()));
        out
    };
    assert!(alphas(&s).contains(&0x80));
    let undo = s.undo_depth();
    s.run("layer.noFill", &Value::Null).unwrap();
    assert!(alphas(&s).iter().all(|a| *a == 0), "{:?}", alphas(&s));
    assert_eq!(s.undo_depth(), undo + 1);
    s.run("layer.restoreFill", &Value::Null).unwrap();
    assert!(alphas(&s).contains(&0x80), "{:?}", alphas(&s));
    // Override: a class's fills set while No Fill is on are hidden, and kept in place of the
    // class's earlier ones.
    let (mut s, id) = no_fill_layer(new_session(Project::default()), true);
    let c = ClassRef::Value("c".into());
    s.run("layer.fillLayers", &json!({"value": "c", "fills": [{"pattern": "hatch"}]})).unwrap();
    s.run("layer.noFill", &Value::Null).unwrap();
    s.run("layer.fillLayers", &json!({"value": "c", "fills": [{"pattern": "dots"}, {"pattern": "hatch"}]})).unwrap();
    s.run("layer.noFill", &Value::Null).unwrap();
    assert!(s.map().layer(id).unwrap().renderer.class_fills(&c).unwrap().is_empty());
    let mark = s.notice_mark();
    s.run("layer.restoreFill", &Value::Null).unwrap();
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
    assert_eq!(s.map().layer(id).unwrap().renderer.class_fills(&c).unwrap().len(), 2, "the dots and hatch set last");
}

#[test]
fn composite_array_edits_keep_active_guard_target() {
    let path = grid_fgb("composite-array-edit", 2);
    for scripted in [false, true] {
        for active_stream in [false, true] {
            let mut s = with_streamed(&path);
            let resident = s.map().layer_by_name("Cities").unwrap().id;
            let stream = s.map().layer_by_name("Streamed").unwrap().id;
            s.active_layer = Some(if active_stream { stream } else { resident });
            let params = json!({"layer": [if active_stream { "Cities" } else { "Streamed" }],
                "field": "guard_x", "create": true, "property": "x", "unit": "deg", "scope": "all"});
            let result = if scripted {
                s.run("script.run", &json!({"script": format!("edit.calculateGeometry {params}")}))
            } else {
                s.run(
                    "task.new",
                    &json!({"name": "Calculate", "steps": [
                        {"title": "Calculate", "command": "edit.calculateGeometry", "params": params}
                    ]}),
                )
                .unwrap();
                s.run("task.run", &json!({"task": "Calculate"}))
            };
            if active_stream {
                assert!(result.unwrap_err().contains("read in place"));
            } else {
                result.unwrap();
                assert!(s.map().layer(resident).unwrap().dataset.fields.iter().any(|f| f.name == "guard_x"));
            }
            assert!(!s.map().layer(stream).unwrap().dataset.fields.iter().any(|f| f.name == "guard_x"));
        }
    }
    let _ = std::fs::remove_file(path);
}

#[test]
fn composite_array_visibility_preserves_list_and_default_targets() {
    for scripted in [false, true] {
        let mut s = world();
        let cities = s.map().layer_by_name("Cities").unwrap().id;
        let rivers = s.map().layer_by_name("Rivers").unwrap().id;
        let countries = s.map().layer_by_name("Countries").unwrap().id;
        s.active_layer = Some(countries);
        let params = json!({"layer":[cities,rivers],"visible":false});
        if scripted {
            s.run("script.run", &json!({"script":format!("layer.visibility {params}\nlayer.visibility {{}}")})).unwrap();
        } else {
            s.run(
                "task.new",
                &json!({"name":"Visibility","steps":[
                    {"title":"List","command":"layer.visibility","params":params},
                    {"title":"Default","command":"layer.visibility","params":{}}
                ]}),
            )
            .unwrap();
            s.run("task.run", &json!({"task":"Visibility"})).unwrap();
        }
        assert!(!s.map().layer(cities).unwrap().visible);
        assert!(!s.map().layer(rivers).unwrap().visible);
        assert!(!s.map().layer(countries).unwrap().visible);
        assert_eq!(s.active_layer, Some(countries));
    }
}
