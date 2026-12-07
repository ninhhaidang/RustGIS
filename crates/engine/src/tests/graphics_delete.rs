//! Deleting a graphic of the map without turning editing on (M1): graphics are annotations, and
//! `graphics.style` and `graphics.edit` already work with editing off.

use super::*;

/// A world with editing off and one rectangle in its graphics layer, selected: the graphics layer's
/// id and the sample's first layer id.
fn with_a_graphic() -> (Session, u32, u32) {
    let mut s = world();
    s.run("edit.enable", &json!({"on": false})).unwrap();
    let layer = s.run("graphics.add", &json!({"shape": "rectangle", "points": [[8.0, 46.0], [10.0, 47.0]]})).unwrap()["layer"]
        .as_u64()
        .unwrap() as u32;
    let other = s.map().layers.iter().find(|l| !l.graphics).unwrap().id;
    s.map_mut().layer_mut(layer).unwrap().selection = vec![0];
    (s, layer, other)
}

fn graphics(s: &Session, layer: u32) -> usize {
    s.map().layer(layer).unwrap().dataset.features.len()
}

#[test]
fn a_selected_graphic_is_deleted_with_editing_off_and_undone() {
    let (mut s, layer, _) = with_a_graphic();
    let depth = s.undo_depth();
    assert_eq!(s.run("edit.delete", &Value::Null).unwrap()["deleted"], 1);
    assert_eq!(graphics(&s, layer), 0);
    assert_eq!(s.undo_depth(), depth + 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(graphics(&s, layer), 1);
}

#[test]
fn a_selection_that_is_not_only_graphics_still_needs_editing() {
    let (mut s, layer, other) = with_a_graphic();
    let rows = s.map().layer(other).unwrap().dataset.features.len();
    s.map_mut().layer_mut(other).unwrap().selection = vec![0];
    let err = s.run("edit.delete", &Value::Null).unwrap_err();
    assert!(err.contains("editing is turned off"), "{err}");
    assert_eq!((graphics(&s, layer), s.map().layer(other).unwrap().dataset.features.len()), (1, rows));
    // A feature of an ordinary layer alone is refused as before.
    s.map_mut().layer_mut(layer).unwrap().selection.clear();
    let err = s.run("edit.delete", &Value::Null).unwrap_err();
    assert!(err.contains("editing is turned off"), "{err}");
}

#[test]
fn nothing_selected_is_still_refused_with_editing_off() {
    let (mut s, layer, _) = with_a_graphic();
    s.map_mut().layer_mut(layer).unwrap().selection.clear();
    let err = s.run("edit.delete", &Value::Null).unwrap_err();
    assert!(err.contains("editing is turned off"), "{err}");
}

/// A graphics layer that keeps an archive (or any other design) has bookkeeping `design::apply`
/// does on a delete, which needs editing: it is refused with editing off, and nothing is lost.
#[test]
fn a_graphic_on_a_layer_with_a_design_still_needs_editing() {
    let (mut s, layer, _) = with_a_graphic();
    s.run("edit.enable", &json!({"on": true})).unwrap();
    let name = s.map().layer(layer).unwrap().name.clone();
    s.run("data.archive", &json!({"layer": name})).unwrap();
    s.run("edit.enable", &json!({"on": false})).unwrap();
    s.map_mut().layer_mut(layer).unwrap().selection = vec![0];
    let err = s.run("edit.delete", &Value::Null).unwrap_err();
    assert!(err.contains("editing is turned off"), "{err}");
    assert_eq!(graphics(&s, layer), 1);
    // With editing on the delete is archived, as for any layer.
    s.run("edit.enable", &json!({"on": true})).unwrap();
    s.run("edit.delete", &Value::Null).unwrap();
    assert_eq!(s.map().layer(layer).unwrap().design.archive.as_ref().map(Vec::len), Some(1));
}

/// A standalone table's rows are not graphics: with editing off, a graphic selected on the map
/// doesn't make "delete these rows" available (the table's Delete button and menu judge it by
/// the same conditions), and the rows stay.
#[test]
fn a_selected_graphic_does_not_make_a_table_delete_available_with_editing_off() {
    let (mut s, layer, _) = with_a_graphic();
    s.run("layer.addDataText", &json!({"fileName": "sites.csv", "text": "id,street\n1,Champ de Mars\n2,Rue Cler\n"})).unwrap();
    s.run("edit.enable", &json!({"on": false})).unwrap();
    s.map_mut().layer_mut(layer).unwrap().selection = vec![0];
    let p = json!({"table": "sites", "rows": [0]});
    assert_eq!(s.why_blocked("edit.delete", &p), Some("editing is turned off (Edit › Edit)"));
    let err = s.run("edit.delete", &p).unwrap_err();
    assert!(err.contains("editing is turned off"), "{err}");
    assert_eq!(s.project.tables[0].dataset.features.len(), 2);
    assert_eq!(graphics(&s, layer), 1);
}
