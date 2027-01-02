//! Map projections and label state.

use crate::common::layer_fixtures::{grid_fgb, view_of, with_raster};
use crate::common::{new_session, world};
use crate::ogc_server;
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// Import Styles says an over-long label expression it drops from a project, a group file and a
/// layer file alike, each a counted loss with its code; a clean layer file says nothing, and so
/// does a raster's file, refused as holding no feature layer to take styles from.
#[test]
fn style_import_says_an_over_long_label_expression_from_each_kind_of_file() {
    let long = "x".repeat(rustgis_data::query::MAX_LEN + 1);
    let s = world();
    let clean = serde_json::to_value(s.map().layers.iter().find(|l| l.name == "Lakes").unwrap()).unwrap();
    let mut lakes = clean.clone();
    lakes["labels"]["by"] = json!({"text": long});
    let mut project = serde_json::to_value(&s.project).unwrap();
    let at = project["maps"][0]["layers"].as_array().unwrap().iter().position(|l| l["name"] == "Lakes").unwrap();
    project["maps"][0]["layers"][at]["labels"]["by"] = json!({"text": long});
    // A raster with an over-long expression rides along in the project and the group: its labels
    // aren't imported, so it adds nothing to the count.
    let r = with_raster();
    let mut raster = serde_json::to_value(r.map().layers.first().unwrap()).unwrap();
    raster["labels"]["by"] = json!({"text": long});
    raster["id"] = json!(9999);
    project["maps"][0]["layers"].as_array_mut().unwrap().push(raster.clone());
    let group = json!({"format": 2, "requires": ["layer-group"],
        "groups": [{"id": 1, "name": "G", "children": [lakes["id"].clone(), 9999]}], "layers": [lakes.clone(), raster.clone()]});
    let said = |text: &str| {
        let mut t = new_session(Project::default());
        let mark = t.notice_mark();
        let ran = t.run("style.import", &json!({"text": text})).map(|_| ());
        let notes = t
            .notices_since(mark)
            .iter()
            .filter(|n| n.text.contains("label expression"))
            .map(|n| (n.text.clone(), n.loss()))
            .collect::<Vec<_>>();
        (ran, notes)
    };
    for (what, text) in [("project", project.to_string()), ("group file", group.to_string()), ("layer file", lakes.to_string())] {
        let (ran, notes) = said(&text);
        assert!(ran.is_ok(), "{what}: {ran:?}");
        assert!(notes.len() == 1 && notes[0].0.contains("1 label expression(s)"), "{what}: {notes:?}");
        assert_eq!(notes[0].1, Some(rustgis_data::loss::LossCode::DroppedOverLimit), "{what}");
    }
    let (ran, notes) = said(&clean.to_string());
    assert!(ran.is_ok() && notes.is_empty(), "{ran:?} {notes:?}");
    let (ran, notes) = said(&raster.to_string());
    assert!(ran.is_err_and(|e| e.contains("no feature layers")) && notes.is_empty(), "{notes:?}");
}

#[test]
fn globe_projection_toggles_renders_and_saves() {
    let mut s = with_raster();
    assert_eq!(s.run("map.projection", &Value::Null).unwrap()["projection"], "globe");
    assert_eq!(s.map().projection, rustgis_map::Projection::Globe);
    // The globe draws vectors, rasters and labels, from any side.
    for (lon, lat, res) in [(-81.0, 42.0, 30_000.0), (100.0, -60.0, 60_000.0), (-81.0, 42.0, 50.0), (0.0, 89.0, 160_000.0)] {
        s.map_mut().camera =
            rustgis_map::Camera { center: rustgis_geom::lonlat_to_merc(rustgis_geom::Coord::new(lon, lat)), res, bearing: 0.0, pitch: 0.0 };
        let png = rustgis_engine::cmd::share::map_png(&mut s, Some(400.0), Some(300.0), None).unwrap();
        assert!(png.len() > 1000);
    }
    assert!(s.run("map.projection", &json!({"type": "nope"})).is_err());
    s.run("map.projection", &json!({"type": "mercator"})).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.map().projection, rustgis_map::Projection::Globe, "undo restores the globe");
    let json = serde_json::to_string(&s.project).unwrap();
    assert!(Project::from_json(&json).unwrap().map().projection == rustgis_map::Projection::Globe);
}

#[test]
fn custom_projections_switch_keep_scale_query_and_render() {
    let mut s = with_raster();
    s.run("map.goToXY", &json!({"lon": 10.0, "lat": 50.0, "scale": 5_000_000})).unwrap();
    let before = s.scale();
    let r = s.run("map.projection", &json!({"type": "europeEqualArea"})).unwrap();
    assert_eq!(r["projection"], "europeEqualArea");
    assert!((s.scale() / before - 1.0).abs() < 0.02, "scale kept: {before} vs {}", s.scale());
    let c = s.map().center_lonlat();
    assert!((c.x - 10.0).abs() < 1e-6 && (c.y - 50.0).abs() < 1e-6, "{c:?}");
    // Identify and box select work in the projection's coordinates.
    let v = s.run("identify", &json!({"lon": 2.35, "lat": 48.85, "tolerancePx": 5})).unwrap();
    assert!(!v.is_null(), "something is under Paris");
    let sel = s.run("select.byRect", &json!({"minLon": 5.0, "minLat": 45.0, "maxLon": 15.0, "maxLat": 55.0})).unwrap();
    assert!(sel["selected"].as_u64().unwrap() > 0);
    assert!(rustgis_engine::cmd::share::map_png(&mut s, Some(400.0), Some(300.0), None).unwrap().len() > 1000);
    // An EPSG code; the raster (UTM 17N) in the map's own system draws without reprojection.
    s.run("map.projection", &json!({"type": "EPSG:32617"})).unwrap();
    s.run("layer.zoomTo", &json!({"layer": "scene"})).unwrap();
    assert!(rustgis_engine::cmd::share::map_png(&mut s, Some(400.0), Some(300.0), None).unwrap().len() > 1000);
    assert!(s.run("map.projection", &json!({"type": "EPSG:4326"})).is_err(), "degrees are refused");
    assert!(s.run("map.projection", &json!({"type": "nope"})).is_err());
    // EPSG:8441 (Laborde), refused while its method had no implementation (#208), switches now;
    // an unknown code is refused and the map keeps its projection.
    s.run("map.projection", &json!({"type": "EPSG:8441"})).unwrap();
    assert_eq!(s.map().projection.code(), "EPSG:8441");
    s.run("map.projection", &json!({"type": "EPSG:32617"})).unwrap();
    assert!(s.run("map.projection", &json!({"type": "EPSG:1"})).is_err());
    assert_eq!(s.map().projection.code(), "EPSG:32617");
    assert!(s.run("map.goToXY", &json!({"lon": 100.0, "lat": 0.0})).is_err(), "folded far side of the UTM zone");
    // Undo and save/reload keep the projection.
    s.run("map.projection", &json!({"type": "mollweide"})).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.map().projection.code(), "EPSG:32617");
    let json = serde_json::to_string(&s.project).unwrap();
    assert_eq!(Project::from_json(&json).unwrap().map().projection.code(), "EPSG:32617");
    assert!(s.run("map.projections", &Value::Null).unwrap().as_array().unwrap().len() >= 10);
    // A project naming a projection this version can't use opens in Web Mercator.
    let broken = json.replace("EPSG:32617", "EPSG:9");
    let reopened = Project::from_json(&broken).unwrap();
    assert_eq!(reopened.map().projection, rustgis_map::Projection::WebMercator);
    assert_eq!(reopened.map().camera, rustgis_map::Camera::world(), "UTM metres aren't read as Mercator ones");
    // Bookmarks follow a projection switch, and the extent history doesn't replay old cameras.
    s.run("map.projection", &json!({"type": "mercator"})).unwrap();
    s.run("map.goToXY", &json!({"lon": 10.0, "lat": 50.0, "scale": 5_000_000})).unwrap();
    // The sample has a "Europe" already: the new one is numbered (#351), and found by its name.
    let europe = s.run("bookmark.add", &json!({"name": "Europe"})).unwrap()["name"].clone();
    assert_eq!(europe, "Europe 2");
    s.run("map.goToXY", &json!({"lon": -100.0, "lat": 40.0})).unwrap();
    assert!(s.can_extent_back());
    s.run("map.projection", &json!({"type": "europeEqualArea"})).unwrap();
    assert!(!s.can_extent_back(), "history from Web Mercator is dropped");
    s.run("bookmark.go", &json!({"name": europe})).unwrap();
    let c = s.map().center_lonlat();
    assert!((c.x - 10.0).abs() < 1e-6 && (c.y - 50.0).abs() < 1e-6, "{c:?}");
    assert!((s.scale() / 5_000_000.0 - 1.0).abs() < 0.02, "{}", s.scale());
    // An export at another size measures its scale bar with its own camera.
    let wide = s.map().ground_res_at(&rustgis_map::Camera { res: s.map().camera.res * 3.0, ..s.map().camera });
    assert!((wide / s.map().ground_res() - 3.0).abs() < 1e-9);
    // The built-in world projections (and Equal Earth by its EPSG code) draw the whole world.
    for p in ["robinson", "equalEarth", "naturalEarth", "winkelTripel", "eckertIV", "EPSG:8857"] {
        s.run("map.projection", &json!({"type": p})).unwrap_or_else(|e| panic!("{p}: {e}"));
        s.run("map.zoomFull", &Value::Null).unwrap();
        let c = s.map().center_lonlat();
        assert!(c.x.abs() < 1.0 && c.y.abs() < 30.0, "{p}: {c:?}");
        let v = s.run("identify", &json!({"lon": 2.35, "lat": 48.85, "tolerancePx": 5})).unwrap();
        assert!(!v.is_null(), "{p}: something is under Paris");
        assert!(rustgis_engine::cmd::share::map_png(&mut s, Some(400.0), Some(300.0), None).unwrap().len() > 1000, "{p}");
    }
}

/// A service refresh assigns new ids: default and named-class moves must not attach to them,
/// and the discarded moves are counted. Undo restores the old features and positions.
#[test]
fn service_refresh_resets_saved_label_moves_with_a_notice() {
    let server = ogc_server::Server::group_fixture();
    let mut s = new_session(Project::default());
    s.run("service.import", &json!({"url":server.root()})).unwrap();
    let id = s.map().layer_by_name("Places").unwrap().id;
    let feature = s.map().layer(id).unwrap().dataset.features[0].id;
    s.run("labels.class.add", &json!({"layer":id,"name":"Named"})).unwrap();
    for class in [None, Some("Named")] {
        let mut p = json!({"layer":id,"feature":feature,"to":[1,1]});
        if let Some(class) = class {
            p["class"] = json!(class);
        }
        s.run("labels.move", &p).unwrap();
    }
    let mark = s.notice_mark();
    s.run("service.refresh", &json!({"layer":id})).unwrap();
    assert!(s.map().layer(id).unwrap().labels.in_order().all(|c| c.moved.is_empty()));
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("2 saved label move(s) reset")));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.map().layer(id).unwrap().labels.in_order().map(|c| c.moved.len()).sum::<usize>(), 2);
    s.run("edit.redo", &Value::Null).unwrap();
    let mark = s.notice_mark();
    s.run("service.refresh", &json!({"layer":id})).unwrap();
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("saved label move(s) reset")));
}

/// A refresh whose service no longer offers a layer says how many saved moves went with it.
#[test]
fn service_refresh_says_how_many_moves_go_with_a_dropped_layer() {
    let server = ogc_server::Server::group_fixture();
    let mut s = new_session(Project::default());
    let group = s.run("service.import", &json!({"url":server.root()})).unwrap()["group"].clone();
    let routes = s.map().layer_by_name("Routes").unwrap().id;
    let feature = s.map().layer(routes).unwrap().dataset.features[0].id;
    s.run("labels.move", &json!({"layer":routes,"feature":feature,"to":[1,1]})).unwrap();
    // The service now offers only Places.
    let items = json!({"rel": "items", "type": "application/geo+json", "href": "collections/places/items?key=fixture-key"});
    server.set(ogc_server::CATALOG, &json!({"collections": [{"id": "places", "title": "Places", "links": [items]}]}).to_string());
    let mark = s.notice_mark();
    // The whole group: a refresh of one layer leaves its siblings as they are.
    s.run("service.refresh", &json!({"group":group})).unwrap();
    assert!(s.map().layer_by_name("Routes").is_none());
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("1 saved label move(s) dropped with layers")));
}

/// Moving a map that holds a streamed layer next to another such map, whose layer has the same id
/// and as many reads but other features, isn't taken for an edit of either: each map is compared
/// with its own earlier version, not with the one that was at its place (#2802).
#[test]
fn moving_maps_with_streamed_layers_is_not_an_edit_of_them() {
    let mut s = new_session(Project::default());
    let mut layer = None;
    let mut files = Vec::new();
    for (name, n) in [("North", 4), ("South", 6)] {
        s.run("map.new", &json!({"name": name})).unwrap();
        let path = grid_fgb(&format!("moved-{name}"), n);
        let r = s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
        files.push(path);
        let id = r["layer"].as_u64().unwrap() as u32;
        assert!(layer.is_none_or(|l| l == id), "the same id in both maps");
        layer = Some(id);
        // Its window read, as drawing does.
        let v = view_of(&mut s, rustgis_geom::Extent::new(-180.0, -80.0, 180.0, 80.0));
        rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    }
    let id = layer.unwrap();
    let state = |s: &Session, map: &str| {
        let l = s.project.maps.iter().find(|m| m.name == map).unwrap().layer(id).unwrap();
        (l.dataset.features.len(), l.source.as_ref().map(|src| src.reads))
    };
    let (north, south) = (state(&s, "North"), state(&s, "South"));
    assert!(north.0 != south.0 && north.1 == south.1, "{north:?} {south:?}");
    s.run("map.move", &json!({"name": "South", "to": 0})).unwrap_or_else(|e| panic!("{e}"));
    let names: Vec<_> = s.project.maps.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names.iter().position(|n| *n == "South"), Some(0), "{names:?}");
    assert_eq!((state(&s, "North"), state(&s, "South")), (north, south));
    // A real edit of a streamed layer is still refused after the move.
    s.run("map.activate", &json!({"name": "North"})).unwrap();
    s.active_layer = Some(id);
    s.map_mut().layer_mut(id).unwrap().selection = vec![0];
    assert!(s.run("edit.delete", &Value::Null).unwrap_err().contains("read in place"));
    assert_eq!(state(&s, "North"), north);
    for f in files {
        let _ = std::fs::remove_file(f);
    }
}
