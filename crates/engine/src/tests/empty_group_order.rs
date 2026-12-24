//! Emptied layer groups keep their place in the Layers outline via an optional `before` anchor
//! saved behind the `empty-group-order` capability (#4065).

use rustgis_data::loss::LossCode;
use rustgis_map::Outline;

use super::*;

fn layer_id(s: &Session, name: &str) -> u32 {
    s.map().layer_by_name(name).unwrap().id
}

/// Issue #4065 repro (subgroup case): `G1 › [Cities, G2 › [Lakes]]`, outdent `Lakes` →
/// `G1 › [Cities, G2 (empty), Lakes]`; undo restores, redo repeats; save + reopen keeps it.
#[test]
fn subgroup_outdent_keeps_empty_group_in_place_across_undo_redo_and_save_reopen() {
    let mut s = world();
    s.run("group.add", &json!({"name": "G1", "layers": ["Cities"]})).unwrap();
    s.run("group.add", &json!({"name": "G2", "layers": ["Lakes"]})).unwrap();
    // Place G2 right below G1 so Indent nests G2 inside G1.
    let g1 = group_named(&s, "G1");
    let g2 = group_named(&s, "G2");
    s.run("group.setParent", &json!({"group": "G2", "parent": "G1", "before": null})).unwrap();
    let (cities, lakes) = (layer_id(&s, "Cities"), layer_id(&s, "Lakes"));
    assert_eq!(s.map().outline(Some(g1)), vec![Outline::Layer(cities), Outline::Group(g2)]);
    assert_eq!(s.map().group(g2).unwrap().before, None);

    // Outdent Lakes (the only layer of G2).
    s.run("layer.outdent", &json!({"layer": "Lakes"})).unwrap();
    assert_eq!(s.map().group(g2).unwrap().children, Vec::<u32>::new());
    assert_eq!(s.map().group(g2).unwrap().before, Some(lakes));
    assert_eq!(
        s.map().outline(Some(g1)),
        vec![Outline::Layer(cities), Outline::Group(g2), Outline::Layer(lakes)],
        "Lakes sits right below the now-empty subgroup G2"
    );

    // Undo restores G2 › [Lakes] with before = None; redo repeats the outdent and anchor.
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.map().group(g2).unwrap().children, vec![lakes]);
    assert_eq!(s.map().group(g2).unwrap().before, None);
    assert_eq!(s.map().outline(Some(g1)), vec![Outline::Layer(cities), Outline::Group(g2)]);

    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(s.map().group(g2).unwrap().before, Some(lakes));
    assert_eq!(s.map().outline(Some(g1)), vec![Outline::Layer(cities), Outline::Group(g2), Outline::Layer(lakes)]);

    // Save and reopen preserves the empty group's place with no read notices.
    let (saved, _) = s.project.saved_text(None).unwrap();
    let saved_json: Value = serde_json::from_str(&saved).unwrap();
    assert!(
        saved_json["requires"].as_array().is_some_and(|r| r.iter().any(|v| v == crate::project::EMPTY_GROUP_ORDER)),
        "requires: {:?}",
        saved_json["requires"]
    );
    let mut reopened = Project::from_json(&saved).unwrap();
    assert!(reopened.take_read_notices(&crate::project::ALL_PARTS).is_empty());
    assert_eq!(reopened.maps[0].group(g2).unwrap().before, Some(lakes));
    assert_eq!(reopened.maps[0].outline(Some(g1)), vec![Outline::Layer(cities), Outline::Group(g2), Outline::Layer(lakes)]);

    // Indenting Lakes back into G2 restores G2 › [Lakes] and clears `before`.
    s.run("layer.indent", &json!({"layer": "Lakes"})).unwrap();
    assert_eq!(s.map().group(g2).unwrap().children, vec![lakes]);
    assert_eq!(s.map().group(g2).unwrap().before, None);
    assert_eq!(s.map().outline(Some(g1)), vec![Outline::Layer(cities), Outline::Group(g2)]);
}

/// Top-level case: outdenting the only layer of a top-level group keeps `[G, Cities, …]`, while
/// a fresh empty group still goes to the end of its level.
#[test]
fn top_level_outdent_keeps_empty_group_in_place_while_fresh_empty_group_goes_to_end() {
    let mut s = four_layer_world();
    let (cities, rivers, lakes, countries) =
        (layer_id(&s, "Cities"), layer_id(&s, "Rivers"), layer_id(&s, "Lakes"), layer_id(&s, "Countries"));
    s.run("group.add", &json!({"name": "G", "layers": ["Cities"]})).unwrap();
    let g = group_named(&s, "G");
    s.run("layer.outdent", &json!({"layer": "Cities"})).unwrap();
    assert_eq!(s.map().group(g).unwrap().before, Some(cities));
    assert_eq!(
        s.map().outline(None),
        vec![Outline::Group(g), Outline::Layer(cities), Outline::Layer(rivers), Outline::Layer(lakes), Outline::Layer(countries)]
    );

    // A fresh empty group has no `before` anchor and still goes to the end.
    s.run("group.add", &json!({"name": "Fresh"})).unwrap();
    let fresh = group_named(&s, "Fresh");
    assert_eq!(s.map().group(fresh).unwrap().before, None);
    assert_eq!(
        s.map().outline(None),
        vec![
            Outline::Group(g),
            Outline::Layer(cities),
            Outline::Layer(rivers),
            Outline::Layer(lakes),
            Outline::Layer(countries),
            Outline::Group(fresh),
        ]
    );
}

/// Adding a layer to an anchored empty group clears `before`; deleting the anchor layer advances
/// `before` to the next sibling (and `None` when none follow).
#[test]
fn adding_layer_clears_group_anchor_and_deleting_anchor_advances_to_next_sibling() {
    let mut s = four_layer_world();
    let (cities, rivers, lakes, countries) =
        (layer_id(&s, "Cities"), layer_id(&s, "Rivers"), layer_id(&s, "Lakes"), layer_id(&s, "Countries"));
    s.run("group.add", &json!({"name": "G", "layers": ["Cities"]})).unwrap();
    let g = group_named(&s, "G");
    s.run("layer.outdent", &json!({"layer": "Cities"})).unwrap();
    assert_eq!(s.map().group(g).unwrap().before, Some(cities));

    // Deleting the anchor layer moves `before` to the next sibling (`Rivers`).
    s.run("layer.remove", &json!({"layer": "Cities"})).unwrap();
    assert_eq!(s.map().group(g).unwrap().before, Some(rivers));
    assert_eq!(s.map().outline(None), vec![Outline::Group(g), Outline::Layer(rivers), Outline::Layer(lakes), Outline::Layer(countries)]);

    // Deleting multiple layers at once skips over all removed siblings to `Countries`.
    s.run("layer.remove", &json!({"layer": ["Rivers", "Lakes"]})).unwrap();
    assert_eq!(s.map().group(g).unwrap().before, Some(countries));
    assert_eq!(s.map().outline(None), vec![Outline::Group(g), Outline::Layer(countries)]);

    // Deleting the last sibling clears `before` to `None`.
    s.run("layer.remove", &json!({"layer": "Countries"})).unwrap();
    assert_eq!(s.map().group(g).unwrap().before, None);
    assert_eq!(s.map().outline(None), vec![Outline::Group(g)]);

    // Undo back to when G was anchored before Rivers, then add a layer into G: `before` clears.
    s.run("edit.undo", &Value::Null).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.map().group(g).unwrap().before, Some(rivers));
    s.run("layer.group", &json!({"layer": "Lakes", "group": "G"})).unwrap();
    assert_eq!(s.map().group(g).unwrap().before, None);
    assert_eq!(s.map().group(g).unwrap().children, vec![lakes]);
}

/// Capability and open/tidy rules for `empty-group-order`:
/// - projects without `before` omit `empty-group-order` and omit `"before"` in JSON;
/// - projects with `before` require `empty-group-order` (verified on the schema fixture too);
/// - a `before` naming a missing id is dropped with a `DroppedReference` notice on open;
/// - a `before` on a non-empty group is cleared on open.
#[test]
fn project_empty_group_order_capability_and_missing_anchor_notice() {
    // Clean project with a normal group and an unanchored empty group: no capability, no `"before"`.
    let mut s = world();
    s.run("group.add", &json!({"name": "Full", "layers": ["Cities"]})).unwrap();
    s.run("group.add", &json!({"name": "Empty"})).unwrap();
    let (plain, _) = s.project.saved_text(None).unwrap();
    let plain_v: Value = serde_json::from_str(&plain).unwrap();
    assert!(!s.project.required_capabilities().contains(&crate::project::EMPTY_GROUP_ORDER));
    assert!(plain_v.get("requires").is_none(), "no requires header when no group has before");
    for g in plain_v["maps"][0]["groups"].as_array().unwrap() {
        assert!(g.get("before").is_none(), "before omitted when None: {g}");
    }

    // Schema fixture opens cleanly with zero notices and requires only `empty-group-order`.
    let fixture_text = include_str!("../../../../schema/fixtures/empty_group_order.rgis");
    let mut fixture = Project::from_json(fixture_text).unwrap();
    assert!(fixture.take_read_notices(&crate::project::ALL_PARTS).is_empty());
    assert_eq!(fixture.required_capabilities(), vec![crate::project::EMPTY_GROUP_ORDER]);
    assert_eq!(fixture.maps[0].outline(None), vec![Outline::Group(2), Outline::Layer(1)]);
    assert_eq!(fixture.maps[0].group(2).unwrap().before, Some(1));

    // A hand-edited file with a `before` naming a missing sibling drops it with a notice.
    let mut bad: Value = serde_json::from_str(fixture_text).unwrap();
    bad["maps"][0]["groups"][0]["before"] = json!(999_999);
    let mut opened = Project::from_json(&bad.to_string()).unwrap();
    let notices = opened.take_read_notices(&crate::project::ALL_PARTS);
    assert!(
        notices.iter().any(|n| n.loss == Some(LossCode::DroppedReference) && n.english().contains("position anchor")),
        "expected invalid anchor notice, got: {:?}",
        notices.iter().map(|n| (n.loss, n.english())).collect::<Vec<_>>()
    );
    assert_eq!(opened.maps[0].group(2).unwrap().before, None);
    assert_eq!(opened.maps[0].outline(None), vec![Outline::Layer(1), Outline::Group(2)]);
    assert!(opened.required_capabilities().is_empty());

    // A hand-edited file with `before` on a group that holds layers clears `before` on open.
    let mut full_bad: Value = serde_json::from_str(fixture_text).unwrap();
    full_bad["maps"][0]["groups"][0]["children"] = json!([1]);
    full_bad["maps"][0]["groups"][0]["before"] = json!(1);
    let mut opened_full = Project::from_json(&full_bad.to_string()).unwrap();
    assert_eq!(opened_full.maps[0].group(2).unwrap().before, None);
    assert!(opened_full.take_read_notices(&crate::project::ALL_PARTS).is_empty());
}

/// Copying/pasting and saving/loading group files remap `before` anchors when the anchor is
/// included, and drop `before` when the anchor isn't copied or saved.
#[test]
fn copy_paste_and_group_file_remap_empty_group_anchors() {
    let mut s = world();
    s.run("group.add", &json!({"name": "G1", "layers": ["Cities"]})).unwrap();
    s.run("group.add", &json!({"name": "G2", "layers": ["Lakes"]})).unwrap();
    s.run("group.setParent", &json!({"group": "G2", "parent": "G1", "before": null})).unwrap();
    s.run("layer.outdent", &json!({"layer": "Lakes"})).unwrap();

    // 1. Copy G1 whole (includes Cities, empty G2 anchored before Lakes, and Lakes) and paste.
    s.run("layer.copy", &json!({"group": "G1"})).unwrap();
    let pasted = s.run("layer.paste", &Value::Null).unwrap();
    let pasted_groups: Vec<u32> = pasted["groups"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();
    assert_eq!(pasted_groups.len(), 2);
    let (g1_copy, g2_copy) = (pasted_groups[0], pasted_groups[1]);
    let cities_copy = layer_id(&s, "Cities copy");
    let lakes_copy = layer_id(&s, "Lakes copy");
    assert_eq!(s.map().group(g2_copy).unwrap().before, Some(lakes_copy));
    assert_eq!(s.map().outline(Some(g1_copy)), vec![Outline::Layer(cities_copy), Outline::Group(g2_copy), Outline::Layer(lakes_copy)]);

    // 2. Copy ONLY G2 (without its sibling anchor Lakes) and paste → anchor is dropped.
    s.run("layer.copy", &json!({"group": "G2"})).unwrap();
    let pasted_empty = s.run("layer.paste", &Value::Null).unwrap();
    let g2_alone = pasted_empty["groups"][0].as_u64().unwrap() as u32;
    assert_eq!(s.map().group(g2_alone).unwrap().before, None);

    // 3. Save G1 as a group file: requires `empty-group-order` and preserves outline on load.
    let dir = std::env::temp_dir().join(format!("rustgis-4065-group-file-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let g1_path = dir.join("g1.rgislyr");
    let g2_path = dir.join("g2.rgislyr");
    s.run("layer.save", &json!({"group": "G1", "path": g1_path.to_string_lossy()})).unwrap();
    let g1_text = std::fs::read_to_string(&g1_path).unwrap();
    let g1_val: Value = serde_json::from_str(&g1_text).unwrap();
    assert!(
        g1_val["requires"].as_array().is_some_and(|r| r.iter().any(|v| v == crate::project::EMPTY_GROUP_ORDER)),
        "group file with anchored empty subgroup requires empty-group-order: {:?}",
        g1_val["requires"]
    );
    s.run("map.new", &json!({"name": "Fresh"})).unwrap();
    s.run("layer.addLayerFile", &json!({"path": g1_path.to_string_lossy()})).unwrap();
    let loaded_g1 = group_named(&s, "G1");
    let loaded_g2 = group_named(&s, "G2");
    let loaded_cities = layer_id(&s, "Cities");
    let loaded_lakes = layer_id(&s, "Lakes");
    assert_eq!(s.map().group(loaded_g2).unwrap().before, Some(loaded_lakes));
    assert_eq!(
        s.map().outline(Some(loaded_g1)),
        vec![Outline::Layer(loaded_cities), Outline::Group(loaded_g2), Outline::Layer(loaded_lakes)]
    );

    // 4. Save G2 alone as a group file: external anchor is dropped so `empty-group-order` is not needed.
    s.run("layer.save", &json!({"group": "G2", "path": g2_path.to_string_lossy()})).unwrap();
    let g2_val: Value = serde_json::from_str(&std::fs::read_to_string(&g2_path).unwrap()).unwrap();
    assert_eq!(g2_val["requires"], json!([crate::cmd::group_file::LAYER_GROUP]));
    assert!(g2_val["groups"][0].get("before").is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

/// Group files with invalid empty-group anchors (missing, self, wrong-level, cyclic) report
/// `LossCode::DroppedReference` on `layer.addLayerFile`; clean files and partial clipboard copies
/// emit no loss notice; overlapping layer/group IDs are refused.
#[test]
fn group_file_reports_invalid_anchors_and_refuses_layer_group_id_collision() {
    let mut s = world();
    s.run("group.add", &json!({"name": "G1", "layers": ["Cities"]})).unwrap();
    s.run("group.add", &json!({"name": "G2", "layers": ["Lakes"]})).unwrap();
    s.run("group.setParent", &json!({"group": "G2", "parent": "G1", "before": null})).unwrap();
    s.run("layer.outdent", &json!({"layer": "Lakes"})).unwrap();

    // Partial clipboard copy (G2 alone) drops the uncopied anchor without a loss notice.
    let from = s.notices.len();
    s.run("layer.copy", &json!({"group": "G2"})).unwrap();
    s.run("layer.paste", &Value::Null).unwrap();
    assert!(
        !s.notices[from..].iter().any(|n| n.loss == Some(LossCode::DroppedReference)),
        "partial clipboard paste should not report DroppedReference"
    );

    let dir = std::env::temp_dir().join(format!("rustgis-4065-gf-loss-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let g1_path = dir.join("g1.rgislyr");
    s.run("layer.save", &json!({"group": "G1", "path": g1_path.to_string_lossy()})).unwrap();
    let clean_text = std::fs::read_to_string(&g1_path).unwrap();
    let _ = std::fs::remove_dir_all(&dir);

    // Clean group file emits no DroppedReference notice.
    s.run("map.new", &json!({"name": "Fresh"})).unwrap();
    let from = s.notices.len();
    s.run("layer.addLayerFile", &json!({"text": clean_text})).unwrap();
    assert!(
        !s.notices[from..].iter().any(|n| n.loss == Some(LossCode::DroppedReference)),
        "clean group file should not report DroppedReference"
    );

    // Missing anchor target emits DroppedReference.
    let mut bad_missing: Value = serde_json::from_str(&clean_text).unwrap();
    bad_missing["groups"][1]["before"] = json!(999_999);
    s.run("map.new", &json!({"name": "BadMissing"})).unwrap();
    let from = s.notices.len();
    s.run("layer.addLayerFile", &json!({"text": bad_missing.to_string()})).unwrap();
    assert!(
        s.notices[from..]
            .iter()
            .any(|n| n.loss == Some(LossCode::DroppedReference) && n.text.contains("1 empty group(s) with an invalid position anchor")),
        "expected DroppedReference notice, got: {:?}",
        s.notices[from..].iter().map(|n| (n.loss, &n.text)).collect::<Vec<_>>()
    );

    // Ambiguous anchor (both a sibling layer and a sibling group share the target id) is dropped
    // with a DroppedReference notice instead of silently guessing the layer.
    let mut bad_ambig: Value = serde_json::from_str(&clean_text).unwrap();
    let lakes_id = bad_ambig["layers"][1]["id"].as_u64().unwrap();
    let g1_id = bad_ambig["groups"][0]["id"].as_u64().unwrap();
    let mut sibling_group = bad_ambig["groups"][1].clone();
    sibling_group["id"] = json!(lakes_id);
    sibling_group["name"] = json!("G3");
    sibling_group["parent"] = json!(g1_id);
    sibling_group.as_object_mut().unwrap().remove("before");
    bad_ambig["groups"].as_array_mut().unwrap().push(sibling_group);
    s.run("map.new", &json!({"name": "BadAmbig"})).unwrap();
    let from = s.notices.len();
    s.run("layer.addLayerFile", &json!({"text": bad_ambig.to_string()})).unwrap();
    assert!(
        s.notices[from..]
            .iter()
            .any(|n| n.loss == Some(LossCode::DroppedReference) && n.text.contains("1 empty group(s) with an invalid position anchor")),
        "expected DroppedReference notice for ambiguous anchor, got: {:?}",
        s.notices[from..].iter().map(|n| (n.loss, &n.text)).collect::<Vec<_>>()
    );
    let ambig_g2 = group_named(&s, "G2");
    assert_eq!(s.map().group(ambig_g2).unwrap().before, None);
}

/// Offline map snapshots with an invalid empty-group `before` anchor are repaired with a
/// `DroppedReference` notice when opening the project, and excluded from map-only imports.
#[test]
fn offline_snapshot_invalid_anchor_repaired_on_open_only() {
    let fixture_text = include_str!("../../../../schema/fixtures/empty_group_order.rgis");
    let mut doc: Value = serde_json::from_str(fixture_text).unwrap();
    let mut snapshot = doc["maps"][0].clone();
    snapshot["name"] = json!("OfflineSnap");
    snapshot["groups"][0]["before"] = json!(999_999);
    doc["offline_areas"] = json!([{
        "id": "0123456789abcdef0123456789abcdef",
        "name": "Area 1",
        "map": "Map",
        "extent": {"min_x": 0.0, "min_y": 0.0, "max_x": 1.0, "max_y": 1.0},
        "created": 0.0,
        "data": snapshot
    }]);
    let text = doc.to_string();

    // Whole project open repairs the snapshot and emits DroppedReference.
    let mut opened = Project::from_json(&text).unwrap();
    let notices = opened.take_read_notices(&crate::project::ALL_PARTS);
    assert!(
        notices.iter().any(|n| n.loss == Some(LossCode::DroppedReference) && n.english().contains("OfflineSnap")),
        "expected offline snapshot DroppedReference notice, got: {:?}",
        notices.iter().map(|n| (n.loss, n.english())).collect::<Vec<_>>()
    );
    assert_eq!(opened.offline_areas[0].data.group(2).unwrap().before, None);

    // Map-only import (`from_import_maps_json`) does not emit a notice for excluded offline snapshots.
    let mut imported = Project::from_import_maps_json(&text, None, 1).unwrap();
    let import_notices = imported.take_read_notices(&crate::project::ALL_PARTS);
    assert!(
        !import_notices.iter().any(|n| n.loss == Some(LossCode::DroppedReference)),
        "map-only import should not report offline snapshot notices: {:?}",
        import_notices.iter().map(|n| (n.loss, n.english())).collect::<Vec<_>>()
    );

    // Single-item normalization (`normalize_after`) also leaves existing offline snapshots untouched.
    let mut untouched: Project = serde_json::from_str(&text).unwrap();
    let after_notices = untouched.normalize_after("while importing the map", false);
    assert!(
        !after_notices.iter().any(|n| n.loss == Some(LossCode::DroppedReference)),
        "normalize_after should not report offline snapshot notices: {:?}",
        after_notices.iter().map(|n| (n.loss, n.english())).collect::<Vec<_>>()
    );
    assert_eq!(untouched.offline_areas[0].data.group(2).unwrap().before, Some(999_999));

    // Copying groups `[B, A]` that share an anchor `T` preserves source outline order `[A, B, T]`.
    let mut s = world();
    let cities = layer_id(&s, "Cities");
    s.run("group.add", &json!({"name": "A"})).unwrap();
    s.run("group.add", &json!({"name": "B"})).unwrap();
    let a = group_named(&s, "A");
    let b = group_named(&s, "B");
    for g in &mut s.map_mut().groups {
        if g.id == a || g.id == b {
            g.before = Some(cities);
        }
    }
    s.run("layer.copy", &json!({"group": ["B", "A"], "layer": ["Cities"]})).unwrap();
    let pasted = s.run("layer.paste", &Value::Null).unwrap();
    let pg: Vec<u32> = pasted["groups"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();
    let cities_copy = layer_id(&s, "Cities copy");
    let a_copy = group_named(&s, "A copy");
    let b_copy = group_named(&s, "B copy");
    assert_eq!(pg, vec![a_copy, b_copy]);
    let top = s.map().outline(None);
    let pos = |item: Outline| top.iter().position(|x| *x == item).unwrap();
    assert!(pos(Outline::Group(a_copy)) < pos(Outline::Group(b_copy)));
    assert!(pos(Outline::Group(b_copy)) < pos(Outline::Layer(cities_copy)));
}
