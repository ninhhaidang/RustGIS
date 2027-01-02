//! Project persistence, linked data, and offline synchronization.

use crate::common::layer_fixtures::{grid_fgb, view_of, with_streamed};
use crate::common::raster_fixture::dem_b64;
use crate::common::session_fixtures::offline_field_session;
use crate::common::{isolate, new_session, world};
use crate::range_server_fixture::{serve_gated, serve_ranges};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// A layer with heights in `EPSG:4979` that 0.13.0 saved without saying what they are in opens as it
/// was saved, and is saved so again: its heights may be from another surface, so none is made up.
#[test]
fn a_project_with_unrecorded_3d_heights_opens_and_saves_without_a_record() {
    let text = include_str!("../../../../schema/fixtures/heights_3d_unrecorded.rgis");
    assert!(!text.contains("crs_block") && !text.contains("crs-block"));
    let project = Project::from_json(text).unwrap();
    let dataset = |p: &Project| p.maps[0].layers[0].dataset.clone();
    let opened = dataset(&project);
    assert_eq!((&opened.crs_block, opened.crs), (&None, Some(rustgis_data::raster::Crs::Epsg(4979))));
    let (text, _) = new_session(project).project.saved_text(None).unwrap();
    assert!(!text.contains("crs_block") && !text.contains("crs-block"));
    assert_eq!(dataset(&Project::from_json(&text).unwrap()), opened);
}

#[test]
fn offline_sync_rejects_incompatible_fields_and_preserves_safe_refreshes() {
    use rustgis_data::{FieldType, Geometry, Value as Attr};
    use rustgis_geom::Coord;

    for mode in ["unchanged", "display_metadata", "source_refresh", "matching_schema_changes", "source_added", "source_reordered"] {
        let mut s = offline_field_session(new_session(Project::default()), &["Assets"], false);
        if mode != "source_refresh" {
            s.run("edit.setValue", &json!({"layer": "Assets", "row": 0, "field": "population", "value": 20})).unwrap();
        }
        if mode == "matching_schema_changes" {
            s.run("edit.deleteField", &json!({"layer": "Assets", "field": "region"})).unwrap();
        }
        s.run("map.activate", &json!({"name": "Map"})).unwrap();
        if mode == "display_metadata" {
            let fields = &mut s.map_mut().layers.iter_mut().find(|l| l.name == "Assets").unwrap().dataset.fields;
            fields[0].name = "NAME".into();
            fields[2].alias = Some("Population estimate".into());
        } else if mode == "source_refresh" || mode == "matching_schema_changes" {
            s.run("edit.deleteField", &json!({"layer": "Assets", "field": "region"})).unwrap();
        } else if mode == "source_added" {
            // Fields are matched by name: one added to the source meanwhile changes nothing.
            s.run("edit.addField", &json!({"layer": "Assets", "name": "inspected", "type": "text"})).unwrap();
        } else if mode == "source_reordered" {
            let source = &mut s.map_mut().layers.iter_mut().find(|l| l.name == "Assets").unwrap().dataset;
            source.fields.swap(0, 1);
            source.features.edit_rows(|rows| {
                for f in rows.iter_mut() {
                    f.attrs.swap(0, 1);
                }
            });
        }
        s.run("offline.sync", &json!({"name": "Fieldwork"})).unwrap();
        let source = &s.map().layer_by_name("Assets").unwrap().dataset;
        let expected = if mode == "source_refresh" { 10 } else { 20 };
        assert_eq!(source.value(0, source.field_index("population").unwrap()), &Attr::Int(expected), "{mode}");
        let offline = &s.project.maps.iter().find(|m| m.name == "Fieldwork (offline)").unwrap().layer_by_name("Assets").unwrap().dataset;
        assert_eq!(offline.fields, source.fields, "{mode}");
        assert_eq!(offline.features, source.features, "{mode}");
        // The synced copy is a map, with layers, of its own (a background run finds its map by it).
        let ids: Vec<u64> = s.project.maps.iter().map(|m| m.instance_id()).collect();
        assert!(ids.iter().enumerate().all(|(i, a)| ids[..i].iter().all(|b| a != b)), "{mode}: {ids:?}");
        let offline_map = s.project.maps.iter().find(|m| m.name == "Fieldwork (offline)").unwrap();
        assert_ne!(
            offline_map.layer_by_name("Assets").unwrap().instance_id(),
            s.map().layer_by_name("Assets").unwrap().instance_id(),
            "{mode}"
        );
    }

    for mode in ["source_deleted", "geometry_only", "offline_added", "offline_removed", "source_type_changed", "empty_offline_schema"] {
        let mut s = offline_field_session(new_session(Project::default()), &["Assets"], mode == "empty_offline_schema");
        if mode == "geometry_only" {
            s.map_mut().layers[0].dataset.features.set_geometry(
                0,
                Some(Geometry::Point(Coord::new(1.1, 1.0))),
                &mut rustgis_data::ZmDrops::default(),
            );
        } else if mode != "empty_offline_schema" {
            s.run("edit.setValue", &json!({"layer": "Assets", "row": 0, "field": "population", "value": 20})).unwrap();
        }
        if mode == "offline_added" || mode == "empty_offline_schema" {
            s.run("edit.addField", &json!({"layer": "Assets", "name": "survey", "type": "long"})).unwrap();
        }
        if mode == "offline_removed" {
            // Removed offline while the source keeps it: the refresh would bring it back.
            s.run("edit.deleteField", &json!({"layer": "Assets", "field": "region"})).unwrap();
        }
        s.run("map.activate", &json!({"name": "Map"})).unwrap();
        match mode {
            "source_deleted" | "geometry_only" => {
                s.run("edit.deleteField", &json!({"layer": "Assets", "field": "region"})).unwrap();
            }
            "source_type_changed" => {
                let source = &mut s.map_mut().layers.iter_mut().find(|l| l.name == "Assets").unwrap().dataset;
                source.fields[2].ty = FieldType::Text;
                source.features.set_value(0, 2, Attr::Text("10".into()));
            }
            _ => {}
        }
        s.mark_saved();
        let before = serde_json::to_value(&s.project).unwrap();
        let undo_depth = s.undo_depth();
        for _ in 0..2 {
            let error = s.run("offline.sync", &json!({"name": "Fieldwork"})).unwrap_err();
            assert!(error.contains("Assets") && error.contains("fields"), "{mode}: {error}");
            assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{mode}");
            assert_eq!(s.undo_depth(), undo_depth, "{mode}");
            assert!(!s.dirty(), "{mode}");
        }
    }
}

/// A field added under the same name both offline and in the source: the source's value in it is
/// compared too, so an edit there on both sides is a conflict, not a silent overwrite.
#[test]
fn offline_sync_field_added_on_both_sides_is_compared() {
    let mut s = offline_field_session(new_session(Project::default()), &["Assets"], false);
    s.run("edit.addField", &json!({"layer": "Assets", "name": "notes", "type": "text"})).unwrap();
    s.run("edit.setValue", &json!({"layer": "Assets", "row": 0, "field": "notes", "value": "crew"})).unwrap();
    s.run("map.activate", &json!({"name": "Map"})).unwrap();
    s.run("edit.addField", &json!({"layer": "Assets", "name": "notes", "type": "text"})).unwrap();
    s.run("edit.setValue", &json!({"layer": "Assets", "row": 0, "field": "notes", "value": "office"})).unwrap();
    let mark = s.notice_mark();
    let done = s.run("offline.sync", &json!({"name": "Fieldwork"})).unwrap();
    assert_eq!(done["conflicts"].as_u64(), Some(1), "{done}");
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("replaced the map's changes") && t.contains("Assets #")), "{said:?}");
    // The office's value, which the crew's replaced, is kept on the area.
    let listed = s.run("offline.conflicts", &json!({"name": "Fieldwork"})).unwrap();
    let list = listed["conflicts"].as_array().unwrap();
    assert_eq!(list.len(), 1, "{listed}");
    assert_eq!(
        (&list[0]["kind"], &list[0]["values"], &list[0]["package"]),
        (&json!("replaced"), &json!({"notes": "office"}), &json!("")),
        "{listed}"
    );
    assert!(list[0].get("geometry").is_none(), "the shape didn't change: {listed}");
}

/// An offline edit to a feature deleted from the source meanwhile is dropped, and the area keeps
/// what the edit changed as the version that lost.
#[test]
fn offline_sync_keeps_an_edit_dropped_for_a_deletion() {
    let mut s = offline_field_session(new_session(Project::default()), &["Assets"], false);
    s.run("edit.setValue", &json!({"layer": "Assets", "row": 0, "field": "name", "value": "crew"})).unwrap();
    s.run("map.activate", &json!({"name": "Map"})).unwrap();
    s.run("select.rows", &json!({"layer": "Assets", "rows": [0]})).unwrap();
    s.run("edit.delete", &Value::Null).unwrap();
    let done = s.run("offline.sync", &json!({"name": "Fieldwork"})).unwrap();
    assert_eq!(done["skipped"].as_u64(), Some(1), "{done}");
    let listed = s.run("offline.conflicts", &json!({"name": "Fieldwork"})).unwrap();
    let list = listed["conflicts"].as_array().unwrap();
    assert_eq!(list.len(), 1, "{listed}");
    assert_eq!(list[0]["kind"], "dropped", "{listed}");
    // Only what the area changed: its name, not its other values or its unmoved shape.
    assert_eq!(list[0]["values"], json!({"name": "crew"}), "{listed}");
    assert!(list[0].get("geometry").is_none(), "{listed}");
    // A sync with nothing in conflict keeps nothing more.
    s.run("offline.sync", &json!({"name": "Fieldwork"})).unwrap();
    assert_eq!(s.project.offline_areas[0].conflicts.len(), 1);
}

#[test]
fn offline_sync_schema_refusal_rolls_back_other_layers_and_can_retry() {
    use rustgis_data::Value as Attr;

    let mut s = offline_field_session(new_session(Project::default()), &["Other", "Assets"], false);
    assert_eq!(s.map().layers[0].name, "Other", "sync the compatible layer before reaching the incompatible one");
    for (name, population) in [("Other", 99), ("Assets", 20)] {
        s.run("edit.setValue", &json!({"layer": name, "row": 0, "field": "population", "value": population})).unwrap();
    }
    s.run("map.activate", &json!({"name": "Map"})).unwrap();
    s.run("edit.deleteField", &json!({"layer": "Assets", "field": "region"})).unwrap();
    let before = serde_json::to_value(&s.project).unwrap();
    let undo_depth = s.undo_depth();
    assert!(s.run("offline.sync", &json!({"name": "Fieldwork"})).is_err());
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
    assert_eq!(s.undo_depth(), undo_depth);

    // Undo and redo invalidate map geometry caches even while restoring the same project data.
    let undo_snapshot = |s: &Session| {
        let mut project = s.project.clone();
        for map in &mut project.maps {
            for layer in &mut map.layers {
                layer.geometry_rev = 0;
            }
        }
        serde_json::to_value(project).unwrap()
    };
    assert!(s.run("edit.undo", &json!(null)).is_ok(), "restore the source field before retrying");
    let before_retry = undo_snapshot(&s);
    let synced = s.run("offline.sync", &json!({"name": "Fieldwork"})).unwrap();
    assert_eq!(synced["updated"], 2);
    for (name, population) in [("Other", 99), ("Assets", 20)] {
        let data = &s.map().layer_by_name(name).unwrap().dataset;
        assert_eq!(data.value(0, data.field_index("population").unwrap()), &Attr::Int(population));
    }
    let after_retry = undo_snapshot(&s);
    assert!(s.run("edit.undo", &json!(null)).is_ok());
    assert_eq!(undo_snapshot(&s), before_retry);
    assert!(s.run("edit.redo", &json!(null)).is_ok());
    assert_eq!(undo_snapshot(&s), after_retry);
}

#[test]
fn workspace_links_thumbnails_animation_profiles_offline_and_cache() {
    let dir = std::env::temp_dir().join(format!("rustgis-ws-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().name.clone();
    // Linked views.
    s.run("map.new", &json!({"name": "Second"})).unwrap();
    s.run("map.activate", &json!({"name": "World"})).unwrap();
    s.run("view.linkViews", &json!({"on": true})).unwrap();
    s.run("map.goToXY", &json!({"lon": 12.5, "lat": 41.9, "scale": 2_000_000})).unwrap();
    let second = s.project.maps.iter().find(|m| m.name == "Second").unwrap();
    let c = second.center_lonlat();
    assert!((c.x - 12.5).abs() < 1e-6 && (second.scale() / 2_000_000.0 - 1.0).abs() < 0.01, "{c:?}");
    // Thumbnails.
    s.run("project.thumbnail", &json!({"create": true})).unwrap();
    assert!(s.project.thumbnail.as_ref().is_some_and(|t| t.len() > 100));
    s.run("map.thumbnail", &json!({"image": s.project.thumbnail.clone().unwrap()})).unwrap();
    assert!(s.run("map.thumbnail", &json!({"image": "bm90"})).is_err());
    s.run("project.thumbnail", &json!({"clear": true})).unwrap();
    assert!(s.project.thumbnail.is_none());
    // Jobs.
    let j = s.run("job.new", &json!({"name": "Check roads", "viewExtent": true})).unwrap()["job"].as_u64().unwrap();
    s.run("job.update", &json!({"job": j, "status": "in progress", "assigned": "field team"})).unwrap();
    assert!(s.run("job.update", &json!({"job": j, "status": "abandoned"})).is_err());
    assert_eq!(s.project.jobs[0].status, "in progress");
    // Animation: two keyframes, exported as frames.
    s.run("animation.add", &Value::Null).unwrap();
    s.run("map.goToXY", &json!({"lon": 2.35, "lat": 48.85, "scale": 4_000_000})).unwrap();
    s.run("animation.add", &json!({"seconds": 1})).unwrap();
    let path = dir.join("anim.zip");
    s.run("animation.export", &json!({"path": path.display().to_string(), "fps": 5, "width": 160, "height": 100})).unwrap();
    let frames = rustgis_data::zip::read(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(frames.len(), 6, "five frames for the second, then the last view");
    assert!(frames.iter().all(|(n, b)| n.ends_with(".png") && b.starts_with(b"\x89PNG")));
    s.run("animation.remove", &json!({"all": true})).unwrap();
    // Profiles over the hill.
    let p = s.run("profile.create", &json!({"layer": dem, "points": [[10.0015, 45.0195], [10.0385, 45.0195]]})).unwrap();
    assert!(p["max"].as_f64().unwrap() > 380.0 && p["gain"].as_f64().unwrap() > 150.0, "{}", p["max"]);
    let auto = s.run("profile.autoComplete", &json!({"layer": dem, "points": [[10.0015, 45.0195], [10.005, 45.0195]]})).unwrap();
    assert!(auto["length"].as_f64().unwrap() > 2500.0, "continues to the edge");
    let cross =
        s.run("profile.crossSection", &json!({"layer": dem, "points": [[10.0015, 45.0195], [10.0385, 45.0195]], "width": 2000})).unwrap();
    assert!((cross["length"].as_f64().unwrap() - 2000.0).abs() < 50.0);
    s.run("layer.template", &json!({"template": "lines", "name": "Trails"})).unwrap();
    s.run(
        "edit.addFeature",
        &json!({"layer": "Trails", "geometry": {"type": "LineString", "coordinates": [[10.002, 45.002], [10.038, 45.038]]}}),
    )
    .unwrap();
    let along = s.run("profile.alongLine", &json!({"layer": dem, "lines": "Trails"})).unwrap();
    assert!(along["samples"].as_array().unwrap().len() > 10);
    assert_eq!(s.run("profile.alongSelected", &json!({"layer": dem, "lines": "Trails"})).unwrap().as_array().unwrap().len(), 1);
    // Infographics and diagnostics.
    s.run("map.goToXY", &json!({"lon": 10.0, "lat": 48.0, "scale": 20_000_000})).unwrap();
    let info = s.run("info.infographic", &Value::Null).unwrap();
    assert!(info["layers"].as_array().unwrap().iter().any(|c| c["layer"] == "Cities" && c["count"].as_u64().unwrap() > 10));
    let d = s.run("info.diagnostics", &Value::Null).unwrap();
    assert!(d["features"].as_u64().unwrap() > 100 && d["rasterPixels"].as_u64().unwrap() == 1600);
    // Offline: download, edit offline, sync back.
    let r = s.run("offline.download", &json!({"name": "Paris", "extent": [1.0, 48.0, 4.0, 50.0]})).unwrap();
    assert!(r["features"].as_u64().unwrap() >= 2);
    s.run("offline.open", &json!({"name": "Paris"})).unwrap();
    assert_eq!(s.map().name, "Paris (offline)");
    s.run("select.byAttributes", &json!({"layer": "Cities", "where": "name = 'Paris'"})).unwrap();
    let row = s.map().layer_by_name("Cities").unwrap().selection[0];
    s.run("edit.setValue", &json!({"layer": "Cities", "row": row, "field": "pop_max", "value": 1})).unwrap();
    for (name, x) in [("Field camp", 2.0), ("Field hut", 2.2)] {
        s.run(
            "edit.addFeature",
            &json!({"layer": "Cities", "geometry": {"type": "Point", "coordinates": [x, 49.0]}, "attributes": {"name": name}}),
        )
        .unwrap();
    }
    // Meanwhile France is edited in the source map; the area's untouched copy mustn't undo that.
    let set_france = |s: &mut Session, v: i64| {
        let world = s.project.maps.iter_mut().find(|m| m.name == "World").unwrap();
        let countries = world.layers.iter_mut().find(|l| l.name == "Countries").unwrap();
        let (ni, pi) = (countries.dataset.field_index("name").unwrap(), countries.dataset.field_index("pop_est").unwrap());
        let features = &mut countries.dataset.features;
        let r = features.rows().position(|f| f.value(ni).to_string() == "France").unwrap();
        if v >= 0 {
            features.set_value(r, pi, rustgis_data::Value::Int(v));
        }
        features.value(r, pi).to_value()
    };
    set_france(&mut s, 12_345);
    let mark = s.notice_mark();
    let sync = s.run("offline.sync", &json!({"name": "Paris"})).unwrap();
    let clean = s.notices_since(mark);
    assert!(clean.iter().all(|n| !n.text.starts_with("Offline area")), "{clean:?}");
    assert_eq!((sync["updated"].as_u64(), sync["added"].as_u64()), (Some(1), Some(2)), "{sync}");
    assert_eq!(set_france(&mut s, -1), rustgis_data::Value::Int(12_345), "the source edit survives the sync");
    let world_map = s.project.maps.iter().find(|m| m.name == "World").unwrap();
    let cities = world_map.layer_by_name("Cities").unwrap();
    assert!(cities.dataset.features.iter().any(|f| f.attrs.iter().any(|v| v.to_string() == "Field camp")));
    assert_eq!(sync["conflicts"], 0, "a change made only in the source is no conflict");
    // Paris changed in both, and the field camp deleted offline but changed in the map: the area's
    // version wins, a warning names both, and Undo restores the map's. The field hut, changed only
    // in the map, is no conflict.
    let paris = |s: &mut Session, map: &str, v: Option<i64>| {
        let m = s.project.maps.iter_mut().find(|m| m.name == map).unwrap();
        let cities = m.layers.iter_mut().find(|l| l.name == "Cities").unwrap();
        let (ni, pi) = (cities.dataset.field_index("name").unwrap(), cities.dataset.field_index("pop_max").unwrap());
        let features = &mut cities.dataset.features;
        let r = features.rows().position(|f| f.value(ni).to_string() == "Paris").unwrap();
        if let Some(v) = v {
            features.set_value(r, pi, rustgis_data::Value::Int(v));
        }
        (features.row(r).unwrap().id(), features.value(r, pi).to_value())
    };
    paris(&mut s, "Paris (offline)", Some(2));
    let (id, _) = paris(&mut s, "World", Some(3));
    /// The features of `map`'s Cities layer, and the row of the one named `name` among them.
    fn named<'a>(s: &'a mut Session, map: &str, name: &str) -> (&'a mut rustgis_data::Features, usize) {
        let m = s.project.maps.iter_mut().find(|m| m.name == map).unwrap();
        let features = &mut m.layers.iter_mut().find(|l| l.name == "Cities").unwrap().dataset.features;
        let i = features.rows().position(|f| f.values().any(|v| v.to_string() == name)).unwrap();
        (features, i)
    }
    let (features, i) = named(&mut s, "Paris (offline)", "Field camp");
    let camp_id = features.remove_row(i).unwrap().as_row().id();
    let (features, i) = named(&mut s, "World", "Field camp");
    features.set_geometry(
        i,
        Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(2.5, 49.0))),
        &mut rustgis_data::ZmDrops::default(),
    );
    let (features, i) = named(&mut s, "World", "Field hut");
    features.set_geometry(
        i,
        Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(2.2, 49.3))),
        &mut rustgis_data::ZmDrops::default(),
    );
    let mark = s.notice_mark();
    let sync = s.run("offline.sync", &json!({"name": "Paris"})).unwrap();
    assert_eq!((sync["updated"].as_u64(), sync["deleted"].as_u64(), sync["conflicts"].as_u64()), (Some(1), Some(1), Some(2)), "{sync}");
    assert_eq!(paris(&mut s, "World", None).1, rustgis_data::Value::Int(2));
    let warned = s.notices_since(mark);
    assert!(
        warned.iter().any(|n| n.text.contains(&format!("Cities #{id}")) && n.text.contains(&format!("Cities #{camp_id}"))),
        "{warned:?}"
    );
    s.run("edit.undo", &json!(null)).unwrap();
    assert_eq!(paris(&mut s, "World", None).1, rustgis_data::Value::Int(3), "Undo restores the map's version");
    let (features, i) = named(&mut s, "World", "Field camp");
    assert_eq!(features.row(i).unwrap().id(), camp_id, "Undo restores the deleted field camp");
    // Paris edited offline but deleted from the map meanwhile: the edit is dropped, and said.
    let world = s.project.maps.iter_mut().find(|m| m.name == "World").unwrap();
    let cities = world.layers.iter_mut().find(|l| l.name == "Cities").unwrap();
    cities.dataset.features.retain_rows(|f| f.id() != id);
    let mark = s.notice_mark();
    let sync = s.run("offline.sync", &json!({"name": "Paris"})).unwrap();
    assert_eq!(sync["skipped"], 1, "{sync}");
    let warned = s.notices_since(mark);
    assert!(warned.iter().any(|n| n.text.contains("deleted from the map") && n.text.contains(&format!("Cities #{id}"))), "{warned:?}");
    s.run("offline.remove", &json!({"name": "Paris"})).unwrap();
    assert!(s.project.maps.iter().all(|m| m.name != "Paris (offline)"));
    // Feature cache.
    s.run("map.activate", &json!({"name": "World"})).unwrap();
    s.run("cache.empty", &Value::Null).unwrap();
    assert_eq!(s.run("info.diagnostics", &Value::Null).unwrap()["cachedLayers"], 0);
    s.run("cache.fill", &Value::Null).unwrap();
    assert!(s.run("info.diagnostics", &Value::Null).unwrap()["cachedLayers"].as_u64().unwrap() >= 4);
    s.run("cache.auto", &json!({"on": true})).unwrap();
    s.run("map.projection", &json!({"type": "mollweide"})).unwrap();
    assert!(s.map().layers.iter().filter(|l| !l.is_raster()).all(|l| l.is_cached("mollweide")));
    s.run("cache.cancel", &Value::Null).unwrap();
    assert!(!s.auto_cache);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn streamed_layers_save_their_source_not_their_features() {
    let path = grid_fgb("saved", 60);
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    let v = view_of(&mut s, rustgis_geom::Extent::new(-180.0, -80.0, 180.0, 80.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    assert_eq!(s.map().layers[0].dataset.features.len(), 3600);
    let text = serde_json::to_string(&s.project).unwrap();
    // The window isn't in the project (3,600 features would be far more than this).
    assert!(text.len() < 20_000, "{}", text.len());
    let mut t = new_session(Project::default());
    t.run("project.openText", &json!({"text": text})).unwrap();
    let l = &t.map().layers[0];
    assert!(l.is_streamed() && l.source.as_ref().unwrap().is_open());
    assert!(l.dataset.features.is_empty());
    let v = view_of(&mut t, rustgis_geom::Extent::new(-180.0, -80.0, 180.0, 80.0));
    rustgis_engine::render::render_png(t.map_mut(), &v).unwrap();
    assert_eq!(t.map().layers[0].dataset.features.len(), 3600);
    // A missing file is reported, not a crash.
    // (The path as the project's JSON spells it: escaped backslashes on Windows.)
    let quoted = serde_json::to_string(&std::path::absolute(&path).unwrap().display().to_string()).unwrap();
    assert!(text.contains(quoted.trim_matches('"')), "{text}");
    let gone = text.replace(quoted.trim_matches('"'), "/nonexistent/gone.fgb");
    let mut u = new_session(Project::default());
    u.run("project.openText", &json!({"text": gone})).unwrap();
    assert!(u.map().layers[0].source.as_ref().unwrap().error.is_some());
    rustgis_engine::render::render_png(u.map_mut(), &v).unwrap();
    let _ = std::fs::remove_file(path);
}

/// A standalone table can hold geometry whose measures were dropped when it was read (a plugin's
/// output, a project file): exporting it says so, to every format, once the file is written, as
/// `share.exportLayer` does. A table read without them, and a write that fails, say nothing of it.
#[test]
fn exporting_a_table_says_its_dropped_z_values() {
    let dir = std::env::temp_dir().join(format!("rustgis-engine-table-zm-{}", std::process::id()));
    // The source apart from the exports: an export over the table's own file is refused.
    std::fs::create_dir_all(dir.join("source")).unwrap();
    let src = dir.join("source").join("wells.geojson");
    std::fs::write(
        &src,
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"depth":30},"geometry":{"type":"Point","coordinates":[1,2,null,30]}}]}"#,
    )
    .unwrap();
    isolate();
    let mut s = new_session(Project::default());
    let (wells, report) = rustgis_data::io::read_path(&src).unwrap();
    assert!(wells.zm_dropped && report.messages.iter().any(|m| m.contains("more numbers")), "premise: the reader dropped them");
    s.project.add_table(wells);
    let said = |s: &Session, mark| -> Vec<String> {
        s.notices_since(mark).iter().filter(|n| n.text.contains("Z or M")).map(|n| n.text.clone()).collect()
    };
    for ext in ["geojson", "csv", "shp", "zip"] {
        let out = dir.join(format!("wells.{ext}")).display().to_string();
        let mark = s.notice_mark();
        s.run("share.exportTable", &json!({"table": "wells", "path": out})).unwrap();
        assert_eq!(
            said(&s, mark),
            [format!("{out}: its geometry lacks the Z or M values that were dropped when wells was read")],
            ".{ext}"
        );
    }
    // The file holds x and y only.
    assert!(std::fs::read_to_string(dir.join("wells.geojson")).unwrap().contains("[1.0,2.0]"));
    // A project file keeps what the table's read lost, as it does a layer's (the Z or M values,
    // the coordinate system, geometry lost to it), so a table opened from one says it too.
    let crs = rustgis_data::raster::Crs::parse("EPSG:3857").unwrap();
    {
        let wells = s.project.tables.last_mut().unwrap();
        wells.crs = Some(crs);
        wells.crs_incomplete = true;
    }
    let project = dir.join("wells.rgis");
    s.run("project.saveAs", &json!({"path": project.display().to_string()})).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": project.display().to_string()})).unwrap();
    let opened = &t.project.tables.get(t.table_index(&json!({"table": "wells"})).unwrap()).unwrap().dataset;
    assert!(opened.zm_dropped && opened.crs_incomplete && opened.crs == Some(crs), "{opened:?}");
    let out = dir.join("opened.geojson").display().to_string();
    let mark = t.notice_mark();
    t.run("share.exportTable", &json!({"table": "wells", "path": out})).unwrap();
    assert_eq!(said(&t, mark), [format!("{out}: its geometry lacks the Z or M values that were dropped when wells was read")]);
    // A write that fails says nothing of what the file would have lacked.
    let missing = dir.join("missing").join("wells.geojson").display().to_string();
    let mark = s.notice_mark();
    assert!(s.run("share.exportTable", &json!({"table": "wells", "path": missing})).is_err());
    assert!(said(&s, mark).is_empty(), "{:?}", s.notices_since(mark));
    // A table read without Z: no notice.
    std::fs::write(
        dir.join("source").join("flat.geojson"),
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"depth":30},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#,
    )
    .unwrap();
    let (flat, _) = rustgis_data::io::read_path(&dir.join("source").join("flat.geojson")).unwrap();
    assert!(!flat.zm_dropped, "premise");
    s.project.add_table(flat);
    for ext in ["geojson", "shp"] {
        let mark = s.notice_mark();
        s.run("share.exportTable", &json!({"table": "flat", "path": dir.join(format!("flat.{ext}"))})).unwrap();
        assert!(said(&s, mark).is_empty(), ".{ext}: {:?}", s.notices_since(mark));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A GeoTIFF's address look (`#bands=…&range=…`) is its layer's once its pixels land, read later
/// (as the browser and an import read them) as when read at once; a palette image stretched by a
/// range is drawn in grey, as its tile layer was, and without a look in its colours.
#[test]
fn an_address_look_holds_when_the_pixels_land_later() {
    use rustgis_data::raster::cog::{Example, example_with};
    use rustgis_map::raster::{AddressLook, RasterLayer, RasterRenderer, Stretch, read_together};
    // A session installs the reader.
    let _s = new_session(Project::default());
    let (base, _) = serve_ranges(example_with(&Example { size: 512, tile: 256, bands: 8, ..Example::default() }));
    let look = AddressLook { bands: vec![4, 2, 1], range: Some((10.0, 200.0)) };
    let mut rl = RasterLayer::unread_in_place(format!("{base}/scene.tif")).with_look(look);
    assert!(rl.data.is_none());
    assert!(read_together(&mut [&mut rl], true).is_empty());
    assert!(rl.data.is_some());
    assert_eq!(rl.style.renderer, RasterRenderer::Rgb { red: 4, green: 2, blue: 1 });
    assert_eq!(rl.style.stretch, Stretch::custom(10.0, 200.0));
    let (classes, _) = serve_ranges(example_with(&Example { size: 512, tile: 256, classes: true, ..Example::default() }));
    let mut stretched =
        RasterLayer::unread_in_place(format!("{classes}/classes.tif")).with_look(AddressLook { bands: vec![], range: Some((0.0, 100.0)) });
    let mut own = RasterLayer::unread_in_place(format!("{classes}/classes.tif"));
    assert!(read_together(&mut [&mut stretched, &mut own], true).is_empty());
    assert!(matches!(stretched.style.renderer, RasterRenderer::Stretch { band: 0, .. }), "{:?}", stretched.style.renderer);
    assert_eq!(own.style.renderer, RasterRenderer::colormap());
    // Saved before its pixels landed (the browser, a read that failed), a layer opens in its look,
    // or its own one, still.
    let mut s = new_session(Project::default());
    let look = AddressLook { bands: vec![4, 2, 1], range: Some((10.0, 200.0)) };
    s.map_mut().add_raster("Scene".to_string(), RasterLayer::unread_in_place(format!("{base}/scene.tif")).with_look(look));
    s.map_mut().add_raster("Classes".to_string(), RasterLayer::unread_in_place(format!("{classes}/classes.tif")));
    let text = serde_json::to_string(&s.project).unwrap();
    let mut s = new_session(Project::default());
    s.run("project.openText", &json!({"text": text})).unwrap();
    let style =
        |name: &str| s.map().layers.iter().find(|l| l.name == name).and_then(|l| l.raster.as_ref()).map(|r| r.style.clone()).unwrap();
    assert_eq!(style("Scene").renderer, RasterRenderer::Rgb { red: 4, green: 2, blue: 1 });
    assert_eq!(style("Scene").stretch, Stretch::custom(10.0, 200.0));
    assert_eq!(style("Classes").renderer, RasterRenderer::colormap());
}

/// A project an older RustGIS saved again (it didn't know `in_place`: the layer was missing there,
/// and saved without the key) reads its cloud-optimised GeoTIFF in place again: a raster layer
/// whose path is a plain web address is read no other way.
#[test]
fn a_project_an_older_rustgis_saved_again_reads_its_cog_in_place() {
    let (base, _) = serve_ranges(rustgis_data::raster::cog::example(512, 256));
    let mut s = new_session(Project::default());
    s.map_mut().add_raster("Scene".to_string(), rustgis_map::raster::RasterLayer::unread_in_place(format!("{base}/scene.tif")));
    let mut text: Value = serde_json::to_value(&s.project).unwrap();
    // As the older RustGIS saved it: the path, without `in_place`.
    let raster = text.pointer_mut("/maps/0/layers/0/raster").and_then(Value::as_object_mut).unwrap();
    assert_eq!(raster.remove("in_place"), Some(json!(true)));
    let mut s = new_session(Project::default());
    s.run("project.openText", &json!({"text": text.to_string()})).unwrap();
    let rl = s.map().layer_by_name("Scene").and_then(|l| l.raster.clone()).unwrap();
    assert!(rl.in_place && rl.error.is_none(), "{:?}", rl.error);
    assert_eq!(rl.preview_ok("test fixture").map(|d| d.width), Some(512));
}

/// A palette COG without its colour table is drawn in grey and says so, also when its pixels land
/// after the layer is added (a project opened, as in the browser and an import): once, and not for
/// one with its table.
#[test]
fn a_palette_without_its_table_says_so_when_its_pixels_land() {
    use rustgis_data::raster::cog::{Example, example_with};
    let clean = example_with(&Example { size: 300, tile: 128, classes: true, ..Example::default() });
    let lossy = example_with(&Example { size: 300, tile: 128, classes: true, no_table: true, ..Example::default() });
    let said = |s: &Session| s.notices.iter().filter(|n| n.text.contains("no colour table")).count();
    for (file, want) in [(lossy, 1), (clean, 0)] {
        let (base, _) = serve_ranges(file);
        let mut s = new_session(Project::default());
        let layer = rustgis_map::raster::RasterLayer::unread_in_place(format!("{base}/classes.tif"));
        s.map_mut().add_raster("Classes".to_string(), layer);
        let text = serde_json::to_string(&s.project).unwrap();
        let mut s = new_session(Project::default());
        s.run("project.openText", &json!({"text": text})).unwrap();
        assert!(s.map().layers.iter().any(|l| l.raster.as_ref().is_some_and(|r| r.data.is_some())), "read on opening");
        assert_eq!(said(&s), want, "{:?}", s.notices.iter().map(|n| n.text.as_str()).collect::<Vec<_>>());
        // Said once for these pixels, however often asked.
        s.notice_landed_rasters();
        s.run("map.zoomIn", &Value::Null).unwrap();
        assert_eq!(said(&s), want);
    }
}

/// The fixture `schema/fixtures/zarr_slice_crs.rgis` (a web store's slice saved with the system typed
/// for its store) opens with that system kept and its shift said once, nothing "set aside" (#5540).
#[test]
fn the_zarr_slice_crs_fixture_keeps_its_typed_system() {
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    s.run("project.openText", &json!({"text": include_str!("../../../../schema/fixtures/zarr_slice_crs.rgis")})).unwrap();
    let layer = s.map().layers.iter().find_map(|l| l.raster.as_ref()).unwrap();
    assert!(layer.data.is_some() && layer.crs.as_deref().is_some_and(|c| c.starts_with("BOUNDCRS[")), "{:?}", layer.crs);
    let said = |t: &str| s.notices_since(mark).iter().filter(|n| n.text.contains(t)).count();
    assert_eq!((said("(conus) isn't applied"), said("is set aside")), (1, 0), "{:?}", s.notices_since(mark));
}

/// Load All Features on a layer whose web source is still opening waits for it to open, rather
/// than fail with "the layer's source isn't open" (the server here holds its answers a while).
#[test]
fn load_all_features_waits_for_a_source_still_opening() {
    use rustgis_data::{Dataset, Feature, Geometry, GeometryType};
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![]);
    for i in 0..100u32 {
        let c = rustgis_geom::Coord::new(f64::from(i) * 0.1, 1.0);
        ds.features.push_row(Feature::new(u64::from(i) + 1, Some(Geometry::Point(c)), vec![]));
    }
    let fgb = rustgis_data::source::fgb::write(&ds).unwrap();
    let (base, _) = serve_ranges(fgb.clone());
    let mut s = new_session(Project::default());
    s.run("layer.addUrl", &json!({"url": format!("{base}/pts.fgb")})).unwrap();
    let text = serde_json::to_string(&s.project).unwrap();
    let gate = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (slow, _) = serve_gated(fgb, true, Some(gate.clone()));
    let mut t = new_session(Project::default());
    t.run("project.openText", &json!({"text": text.replace(&base, &slow)})).unwrap();
    let layer = t.map().layers.iter().find(|l| l.is_streamed()).unwrap().clone();
    // Started as the view starts it, and held by the server: still opening when the load begins.
    let mut started = layer.source.clone().unwrap();
    started.open().unwrap();
    assert!(!started.is_open() && started.is_pending());
    let load = std::thread::Builder::new().spawn(move || layer.load_all()).unwrap();
    // Still waiting while the server holds its answers, rather than failed at once.
    std::thread::sleep(std::time::Duration::from_millis(300)); // test-wait: legacy delay before asserting the source load is still blocked
    assert!(!load.is_finished(), "the load didn't wait for the source: {:?}", load.join().unwrap().err());
    gate.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(load.join().unwrap().unwrap().features.len(), 100);
}

#[test]
fn geojson_read_in_place_when_asked_or_large() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("i", FieldType::Integer)]);
    for i in 0..500 {
        ds.push(Some(Geometry::Point(Coord::new(-170.0 + i as f64 * 0.68, (i % 50) as f64))), vec![V::Int(i)]);
    }
    let p = std::env::temp_dir().join(format!("rustgis-engine-{}-pts.geojson", std::process::id()));
    rustgis_data::io::write_path(&ds, &p).unwrap();
    // Small: loaded whole, as before.
    let mut s = new_session(Project::default());
    let r = s.run("layer.addData", &json!({"path": p.display().to_string()})).unwrap();
    assert!(!s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap().is_streamed());
    // Asked to stream: read in place, saved as its file, opened again in place.
    let mut s = new_session(Project::default());
    let r = s.run("layer.addData", &json!({"path": p.display().to_string(), "stream": true})).unwrap();
    assert_eq!(r["streamed"], true, "{r}");
    let id = r["layer"].as_u64().unwrap() as u32;
    let v = view_of(&mut s, rustgis_geom::Extent::new(-180.0, -10.0, 180.0, 60.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    assert_eq!(s.map().layer(id).unwrap().dataset.features.len(), 500);
    let text = serde_json::to_string(&s.project).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.openText", &json!({"text": text})).unwrap();
    assert!(t.map().layers[0].is_streamed() && t.map().layers[0].source.as_ref().unwrap().is_open());
    // Load All Features: the same features as a whole read.
    s.run("layer.loadAll", &json!({"layer": id})).unwrap();
    let whole = rustgis_data::io::read_path(&p).unwrap().0;
    assert_eq!(s.map().layer(id).unwrap().dataset.features, whole.features);
    // Larger than IN_PLACE_ABOVE (trailing whitespace pads it): read in place without being asked,
    // and streamed past STREAM_ABOVE features.
    let n = rustgis_map::source::STREAM_ABOVE as usize + 1;
    let mut many = Dataset::new("many", GeometryType::Point, vec![Field::new("i", FieldType::Integer)]);
    for i in 0..n {
        many.push(Some(Geometry::Point(Coord::new(-179.0 + 358.0 * i as f64 / n as f64, 0.0))), vec![V::Int(i as i64)]);
    }
    let large = std::env::temp_dir().join(format!("rustgis-engine-{}-large.geojson", std::process::id()));
    let mut text = rustgis_data::io::to_geojson(&many).to_string().into_bytes();
    let json_len = text.len();
    let pad = (rustgis_data::source::geojson::IN_PLACE_ABOVE as usize + 1).saturating_sub(text.len());
    text.resize(text.len() + pad, b' ');
    std::fs::write(&large, &text).unwrap();
    let mut u = new_session(Project::default());
    let r = u.run("layer.addData", &json!({"path": large.display().to_string()})).unwrap();
    assert_eq!(r["streamed"], true, "{r}");
    assert_eq!(r["features"], n as u64, "{r}");
    // A large file that isn't JSON says why, rather than falling back to a whole read.
    text.truncate(json_len / 2);
    text.resize(rustgis_data::source::geojson::IN_PLACE_ABOVE as usize + 1, b' ');
    std::fs::write(&large, &text).unwrap();
    let e = u.run("layer.addData", &json!({"path": large.display().to_string()})).unwrap_err();
    assert!(e.contains("GeoJSON") && !e.contains("too large"), "{e}");
    let _ = std::fs::remove_file(&large);
    // A document that isn't a FeatureCollection is read whole even when asked to stream.
    let one = std::env::temp_dir().join(format!("rustgis-engine-{}-one.geojson", std::process::id()));
    std::fs::write(&one, r#"{"type":"Point","coordinates":[1,2]}"#).unwrap();
    let r = s.run("layer.addData", &json!({"path": one.display().to_string(), "stream": true})).unwrap();
    assert!(!s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap().is_streamed());
    let _ = std::fs::remove_file(p);
    let _ = std::fs::remove_file(one);
}

/// Add Data and its upload command keep mixed collections, and clean files keep one layer.
#[test]
fn json_collection_imports_keep_each_geometry_type() {
    use base64::Engine;
    use rustgis_data::{Coord, Geometry, GeometryType, Value};

    let point = json!({"type":"Point", "coordinates":[1,2]});
    let line = json!({"type":"LineString", "coordinates":[[2,3],[3,4]]});
    let polygon = json!({"type":"Polygon", "coordinates":[[[4,4],[5,4],[5,5],[4,4]]]});
    let geojson = |geometry| {
        json!({
            "type":"FeatureCollection",
            "features":[{"type":"Feature", "properties":{"label":"one"}, "geometry":geometry}]
        })
    };
    let topojson = |geometry| {
        json!({
            "type":"Topology",
            "objects":{"shape":{"type":"GeometryCollection", "geometries":[geometry]}},
            "arcs":[[[2,3],[3,4]], [[4,4],[5,4],[5,5],[4,4]]]
        })
    };
    let mixed = json!({"type":"GeometryCollection","geometries":[
        polygon, {"type":"GeometryCollection","geometries":[point.clone(),line]}
    ]});
    let topo_mixed = json!({"type":"GeometryCollection","properties":{"label":"one"},"geometries":[
        {"type":"Polygon","arcs":[[1]]},
        {"type":"GeometryCollection","geometries":[point.clone(),{"type":"LineString","arcs":[0]}]}
    ]});
    let topo_clean = json!({"type":"Point","coordinates":[1,2],"properties":{"label":"one"}});
    let point = Geometry::Point(Coord::new(1.0, 2.0));
    for (ext, mixed, clean) in [
        ("geojson", geojson(mixed), geojson(json!({"type":"Point","coordinates":[1,2]}))),
        ("topojson", topojson(topo_mixed), topojson(topo_clean)),
    ] {
        let name = format!("shape.{ext}");
        for (input, kinds) in
            [(mixed, &[GeometryType::Polygon, GeometryType::Polyline, GeometryType::Point][..]), (clean, &[GeometryType::Point][..])]
        {
            let text = input.to_string();
            let mut targets = vec![(
                "layer.addDataBytes",
                json!({"fileName":name,"data":base64::engine::general_purpose::STANDARD.encode(&text),"name":"sites"}),
            )];
            #[cfg(not(target_arch = "wasm32"))]
            let file = {
                struct Remove(String);
                impl Drop for Remove {
                    fn drop(&mut self) {
                        let _ = std::fs::remove_file(&self.0);
                    }
                }
                let file =
                    Remove(std::env::temp_dir().join(format!("json-collection-import-{}.{ext}", std::process::id())).display().to_string());
                std::fs::write(&file.0, &text).unwrap();
                targets.push(("layer.addData", json!({"path":file.0,"name":"sites","qgisStyle":false})));
                file
            };
            for (command, params) in targets {
                let mut s = new_session(Project::new("t"));
                let out = if command == "layer.addData" {
                    let work = rustgis_engine::cmd::reads::read_ahead(&mut s, command, &params).unwrap();
                    assert!(work.reads(), "{ext} read ahead");
                    let ready = work.run(&rustgis_analysis::control::Control::new()).unwrap();
                    rustgis_engine::cmd::reads::read_land(&mut s, ready).unwrap()
                } else {
                    s.run(command, &params).unwrap()
                };
                let ids: Vec<_> = match out["layers"].as_array() {
                    Some(ids) => ids.iter().map(|id| u32::try_from(id.as_u64().unwrap()).unwrap()).collect(),
                    None => vec![u32::try_from(out["layer"].as_u64().unwrap()).unwrap()],
                };
                let layers: Vec<_> = ids.iter().map(|id| s.map().layer(*id).unwrap()).collect();
                assert_eq!(layers.iter().map(|l| l.dataset.geometry_type).collect::<Vec<_>>(), kinds, "{command} {ext}");
                assert_eq!(out["features"], kinds.len());
                assert!(s.losses_given().is_empty(), "{command} {name}: {:?}", s.notices);
                let split = kinds.len() > 1;
                for layer in layers {
                    let expected =
                        if split { rustgis_data::source::split::layer_name("sites", layer.dataset.geometry_type) } else { "sites".into() };
                    assert_eq!(layer.name, expected);
                    let row = layer.dataset.features.row(0).unwrap();
                    assert_eq!(row.id(), 1);
                    assert_eq!(row.value(0), &Value::Text("one".into()));
                    if layer.dataset.geometry_type == GeometryType::Point {
                        assert_eq!(row.geometry().as_deref(), Some(&point));
                    }
                }
                assert_eq!(s.notices.iter().any(|n| n.text.contains("1 feature has more than one geometry type")), split);
                if split {
                    let ext_val = s.run("map.extent", &json!({})).unwrap();
                    let bounds = ext_val["extent"].as_array().unwrap();
                    let min_x = bounds[0].as_f64().unwrap();
                    let min_y = bounds[1].as_f64().unwrap();
                    let max_x = bounds[2].as_f64().unwrap();
                    let max_y = bounds[3].as_f64().unwrap();
                    assert!(
                        min_x <= 1.0 && min_y <= 2.0 && max_x >= 5.0 && max_y >= 5.0,
                        "{command} {ext}: view extent {ext_val} must cover all split layers"
                    );
                }
                #[cfg(not(target_arch = "wasm32"))]
                if command == "layer.addData" && ext == "geojson" && split {
                    assert!(s.run("source.publish", &json!({"layer":ids[0]})).is_err());
                    assert_eq!(std::fs::read_to_string(&file.0).unwrap(), text);
                }
                s.run("edit.undo", &json!({})).unwrap();
                assert!(s.map().layers.is_empty());
            }
        }
    }
}

/// A template keeps no copies of the data: offline snapshots, archived edits and a streamed
/// layer's file would each bring features back when it opens.
#[test]
fn project_template_carries_no_data() {
    let path = grid_fgb("template-streamed", 20);
    let mut s = with_streamed(&path);
    s.run("offline.download", &json!({"name": "Paris", "extent": [1.0, 48.0, 4.0, 50.0]})).unwrap();
    s.run("data.archive", &json!({"layer": "Cities"})).unwrap();
    s.run("edit.setValue", &json!({"layer": "Cities", "row": 0, "field": "name", "value": "Renamed"})).unwrap();
    s.run("graphics.add", &json!({"shape": "rectangle", "points": [[0, 45], [10, 55]]})).unwrap();
    let mut table = rustgis_data::Dataset::new(
        "Visits",
        rustgis_data::GeometryType::None,
        vec![rustgis_data::Field::new("n", rustgis_data::FieldType::Integer)],
    );
    table.push(None, vec![rustgis_data::Value::Int(1)]);
    table.source = Some(path.display().to_string());
    s.project.add_table(table);
    assert!(!s.project.offline_areas.is_empty());
    let offline = s.project.offline_areas.len();
    let archived: usize = s
        .project
        .maps
        .iter()
        .chain(s.project.offline_areas.iter().map(|area| &area.data))
        .flat_map(|map| &map.layers)
        .filter_map(|layer| layer.design.archive.as_ref())
        .map(Vec::len)
        .sum();
    assert!(archived > 0, "the fixture has archived edits to omit");
    let before = serde_json::to_value(&s.project).unwrap();
    let mark = s.notice_mark();
    let (_, bytes) = rustgis_engine::cmd::items::item_bytes(&mut s, "template", &Value::Null).unwrap();
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "template export preserves the live project");
    // The streamed layer has both its reload source and record-only provenance; the table
    // has its own provenance. All three owning references are omitted, independently of rows.
    for (kind, count) in [("offline area(s)", offline), ("archived edit record(s)", archived), ("data source reference(s)", 3)] {
        let expected = format!("{count} {kind} left out of the template, which keeps no features");
        let notices: Vec<_> =
            s.notices_since(mark).iter().filter(|notice| notice.text.contains(kind)).map(|notice| notice.text.as_str()).collect();
        assert_eq!(notices, [expected.as_str()], "one exact omission count for {kind}");
    }
    let text = String::from_utf8(bytes).unwrap();
    assert!(!text.contains(path.to_str().unwrap()), "the streamed layer's file is in the template");
    let t: Project = serde_json::from_str(&text).unwrap();
    assert!(t.offline_areas.is_empty());
    assert!(t.tables.iter().all(|t| t.dataset.features.is_empty() && t.dataset.source.is_none()));
    assert!(t.maps.iter().flat_map(|m| &m.layers).all(|l| l.dataset.features.is_empty()), "graphics and features stay out");
    let cities = t.maps[0].layer_by_name("Cities").unwrap();
    assert_eq!(cities.design.archive.as_ref().map(Vec::len), Some(0), "archiving stays on, without its edits");
    let streamed = t.maps[0].layer_by_name("Streamed").unwrap();
    assert!(streamed.source.is_none() && streamed.dataset.features.is_empty());
    let mut opened = new_session(Project::default());
    opened.run("project.fromTemplate", &json!({"text": text, "name": "Setup"})).unwrap();
    assert!(opened.project.maps.iter().flat_map(|m| &m.layers).all(|l| l.dataset.features.is_empty()));
    let mut clean = new_session(Project::default());
    let mark = clean.notice_mark();
    rustgis_engine::cmd::items::item_bytes(&mut clean, "template", &Value::Null).unwrap();
    assert!(clean.notices_since(mark).is_empty(), "a clean template has no omissions: {:?}", clean.notices_since(mark));
}

/// What a saving command would save is told apart from another map, layer or group that has taken
/// its name since.
#[test]
fn what_an_item_save_names_is_told_apart_from_its_namesake() {
    use rustgis_engine::cmd::items::{saved_by, saves};
    let mut s = world();
    s.run("group.add", &json!({"name": "Places", "layers": ["Cities"]})).unwrap();
    s.run("map.new", &json!({"name": "Second"})).unwrap();
    s.run("map.activate", &json!({"name": s.project.maps[0].name.clone()})).unwrap();
    let group = json!({"kind": "layer", "group": "Places"});
    let (command, params, name) = saved_by(&s, "layer", &group).unwrap().unwrap();
    assert!((command, params.get("format")) == ("layer.save", None) && name.starts_with("Places"), "{params} {name}");
    let (places, second) = (saves(&s, command, &params), saves(&s, "map.save", &json!({"map": "Second"})));
    assert!(!places.is_empty() && !second.is_empty());
    assert_eq!(saves(&s, command, &params), places);
    s.run("group.set", &json!({"group": "Places", "name": "Was"})).unwrap();
    assert!(saves(&s, command, &params).is_empty());
    // An empty group removed, and another given its id and its name: past the last id, a new one
    // takes the lowest that is free.
    s.map_mut().layers.iter_mut().find(|l| l.name == "Lakes").unwrap().id = u32::MAX;
    let empty = json!({"group": "Empty"});
    let mut add = || {
        s.run("group.add", &json!({"name": "Empty"})).unwrap();
        let saved = (s.map().groups.iter().find(|g| g.name == "Empty").unwrap().id, saves(&s, command, &empty));
        s.run("group.remove", &empty).unwrap();
        saved
    };
    let (was, again) = (add(), add());
    assert!(was.0 == again.0 && was.1 != again.1, "{was:?} {again:?}");
    s.run("group.add", &json!({"name": "Places", "layers": ["Rivers"]})).unwrap();
    assert_ne!(saves(&s, command, &params), places);
    s.project.maps[1].name = "Was".into();
    s.project.maps[0].name = "Second".into();
    assert_ne!(saves(&s, "map.save", &json!({"map": "Second"})), second);
    assert!(saved_by(&s, "obj", &json!({"layer": "Cities"})).unwrap().unwrap().1["format"] == "obj");
}

#[test]
fn multiband_rasters_keep_pending_rgb_on_reopen() {
    use rustgis_data::loss::LossCode;
    use rustgis_data::raster::cog::{Example, example_with};
    use rustgis_map::raster::RasterRenderer;
    let (base, _) = serve_ranges(example_with(&Example { size: 64, tile: 16, bands: 4, ..Example::default() }));
    let mut s = new_session(Project::default());
    s.in_place_wait = false;
    let added = s.run("layer.addUrl", &json!({"url": format!("{base}/scene.tif"), "name": "Pending"})).unwrap();
    assert_eq!(added["reading"], true);
    assert_eq!(added.get("rgb"), Some(&Value::Null));
    let text = serde_json::to_string(&s.project).unwrap();
    let mut reopened = new_session(Project::default());
    reopened.run("project.openText", &json!({"text": text})).unwrap();
    let raster = reopened.map().layer_by_name("Pending").unwrap().raster.as_ref().unwrap();
    assert_eq!(raster.style.renderer, RasterRenderer::Rgb { red: 0, green: 1, blue: 2 }, "pending RGB must survive reopening");
    let notes: Vec<_> = reopened.notices.iter().filter(|n| n.loss() == Some(LossCode::AssumedBandColours)).collect();
    assert_eq!(notes.len(), 1);
    assert!(notes[0].text.starts_with("1 raster layer(s)"));

    let saved = serde_json::to_string(&reopened.project).unwrap();
    let mut restored = new_session(Project::default());
    restored.run("project.openText", &json!({"text": saved})).unwrap();
    let raster = restored.map().layer_by_name("Pending").unwrap().raster.as_ref().unwrap();
    assert_eq!(raster.style.renderer, RasterRenderer::Rgb { red: 0, green: 1, blue: 2 });
    assert!(restored.notices.iter().all(|n| n.loss() != Some(LossCode::AssumedBandColours)));
}

#[test]
fn parameter_error_codes_reach_command_results() {
    use rustgis_data::error::ErrorCode::{self, InvalidParameter, MissingParameter};
    let mut session = new_session(Project::default());
    let map_name = session.map().name.clone();
    // Trace: Session::run -> project::{log, export_log, log_commands}; no filesystem
    // work is reached by these export refusals. Detail remains unchanged after the code.
    for (command, params, code, detail) in [
        ("project.exportLog", json!({}), MissingParameter, "path is required"),
        ("project.exportLog", json!({"path": 7}), InvalidParameter, "path is required"),
        ("project.exportLog", json!({"path": null}), InvalidParameter, "path is required"),
        (
            "project.exportLog",
            json!({"path": "log.csv", "format": "jsonl"}),
            InvalidParameter,
            "format jsonl doesn't match the path's .csv",
        ),
        ("project.exportLog", json!({"path": "log", "format": "xml"}), InvalidParameter, "format is csv or jsonl"),
        ("project.exportLog", json!({"path": "log"}), InvalidParameter, "give a .csv or .jsonl path, or a format (csv or jsonl)"),
        ("project.log", json!({"since": -1}), InvalidParameter, "since must be a number, 0 or more"),
        ("project.log", json!({"until": "tomorrow"}), InvalidParameter, "until must be a number, 0 or more"),
        ("project.log", json!({"command": []}), InvalidParameter, "command must be a command id, or the start of one"),
        ("project.log", json!({"failed": "true"}), InvalidParameter, "failed must be true or false"),
        ("project.log", json!({"limit": 1.5}), InvalidParameter, "limit must be a whole number, 1 or more"),
        ("project.logCommands", json!({"on": "true"}), InvalidParameter, "on must be true or false"),
        // Shared helpers: project::rename -> within; navigate's map.move -> move_item;
        // navigate::basemap -> opaque_color. Both colour refusal branches are exercised.
        (
            "project.rename",
            json!({"name": "x".repeat(201)}),
            InvalidParameter,
            "name is 201 characters: a project's name takes at most 200",
        ),
        ("map.move", json!({"name": map_name}), MissingParameter, "to is required (an index)"),
        ("map.move", json!({"name": map_name, "to": -1}), InvalidParameter, "to is required (an index)"),
        (
            "map.basemap",
            json!({"name": "none", "color": "#ffffff80"}),
            InvalidParameter,
            "color must be \"#RRGGBB\" (opaque), not '#ffffff80'",
        ),
        ("map.basemap", json!({"name": "none", "color": 1}), InvalidParameter, "color must be \"#RRGGBB\" or null"),
    ] {
        let error = session.run(command, &params).unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), Some(code), "{command}: {error}");
        assert_eq!(error, code.message(detail), "{command}");
    }
    assert!(session.run("project.log", &json!({"since": null, "limit": 1})).is_ok());
    assert!(session.run("project.logCommands", &json!({"on": false})).is_ok());
    assert!(session.run("map.move", &json!({"name": map_name, "to": "0"})).is_ok());
    assert!(session.run("map.basemap", &json!({"name": "none", "color": null})).is_ok());
}
