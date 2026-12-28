//! The project's coordinate system (#2032 C3a): saved only when set, with `project-crs`; new maps
//! drawn in it and new empty layers held in it; taken from the first layer added, as a new project
//! does, with the map it went into when that was empty.

use rustgis_data::raster::Crs;
use serde_json::{Value, json};

use crate::{Project, Session};

/// Swiss LV95, a projected system a map can be drawn in.
const LV95: Crs = Crs::Epsg(2056);

fn saved(s: &Session) -> Value {
    serde_json::to_value(&s.project).unwrap()
}

fn requires(v: &Value) -> Vec<String> {
    v.get("requires")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|c| c.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

/// A new project takes its system from the first layer added; until it has, it needs no capability,
/// so an older release still opens it.
#[test]
fn a_new_project_waits_for_its_first_layer_without_requiring_project_crs() {
    let s = Session::new(Project::default());
    let v = saved(&s);
    assert!(v.get("coordinate_system").is_none() && v["crs_from_first_layer"] == json!(true), "{v}");
    assert!(requires(&v).is_empty(), "{v}");
    let mut s = Session::new(Project::default());
    let info = s.run("info.project", &json!({})).unwrap();
    assert_eq!(info["coordinateSystem"], json!({"crs": null, "label": null, "mapsCanUse": null, "fromFirstLayer": true}));
    s.run("project.new", &json!({})).unwrap();
    assert!(s.project.crs_from_first_layer, "project.new starts with it on");
    // The sample is a finished atlas, not a new project.
    assert!(!crate::sample::world_project().crs_from_first_layer);
}

/// WGS 84 with a height is the longitude/latitude every layer without a system is in, so a first layer
/// in it leaves the project as one does, the map's view and all; another system in degrees is taken.
#[test]
fn a_first_layer_in_wgs_84_with_a_height_leaves_the_project_as_it_was() {
    for (crs, taken) in [(4979, None), (4267, Some(Crs::Epsg(4267)))] {
        let mut layer = rustgis_map::Layer::new(1, rustgis_data::Dataset::new("wells", rustgis_data::GeometryType::Point, Vec::new()));
        layer.dataset.crs = Some(Crs::Epsg(crs));
        assert_eq!(crate::cmd::project::layer_system(&layer), taken, "EPSG:{crs}");
    }
}

/// A project saved without the option, as every project before it was on, keeps it off.
#[test]
fn a_project_saved_without_the_option_keeps_it_off() {
    let mut old = saved(&Session::new(Project::default()));
    old.as_object_mut().unwrap().remove("crs_from_first_layer");
    let mut s = Session::new(Project::default());
    s.run("project.openText", &json!({"text": old.to_string()})).unwrap();
    assert!(!s.project.crs_from_first_layer);
    let (dir, path) = lv95_file("old");
    s.run("layer.addData", &json!({"path": path})).unwrap();
    assert_eq!((s.project.coordinate_system, s.map().projection.code()), (None, "mercator".to_string()));
    assert!(saved(&s).get("crs_from_first_layer").is_none());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_coordinate_system_is_set_saved_reopened_and_undone() {
    let mut s = Session::new(Project::default());
    let out = s.run("project.coordinateSystem", &json!({"crs": "2056"})).unwrap();
    assert_eq!(out, json!({"crs": "EPSG:2056", "label": "EPSG:2056", "mapsCanUse": true, "fromFirstLayer": true}));
    let v = saved(&s);
    assert_eq!(requires(&v), ["project-crs"]);
    let mut t = Session::new(Project::default());
    t.run("project.openText", &json!({"text": v.to_string()})).unwrap();
    assert_eq!(t.project.coordinate_system, Some(LV95));
    // The option alone doesn't need it: it changes nothing an older reader draws, holds or saves.
    s.run("project.coordinateSystem", &json!({"crs": null, "fromFirstLayer": false})).unwrap();
    assert_eq!((s.project.coordinate_system, s.project.crs_from_first_layer), (None, false));
    assert!(requires(&saved(&s)).is_empty());
    s.run("project.coordinateSystem", &json!({"fromFirstLayer": true})).unwrap();
    assert!(requires(&saved(&s)).is_empty());
    // Omitted keys are kept; Undo takes each step back.
    s.run("project.coordinateSystem", &json!({"crs": "EPSG:32632"})).unwrap();
    assert_eq!((s.project.coordinate_system, s.project.crs_from_first_layer), (Some(Crs::Epsg(32632)), true));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!((s.project.coordinate_system, s.project.crs_from_first_layer), (None, true));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!((s.project.coordinate_system, s.project.crs_from_first_layer), (None, false));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!((s.project.coordinate_system, s.project.crs_from_first_layer), (Some(LV95), true));
}

#[test]
fn the_command_refuses_what_it_cant_read() {
    let mut s = Session::new(Project::default());
    for p in
        [json!({}), json!({"crs": 7}), json!({"crs": "EPSG:999999999"}), json!({"crs": "not a system"}), json!({"fromFirstLayer": "yes"})]
    {
        assert!(s.run("project.coordinateSystem", &p).is_err(), "{p}");
    }
    assert_eq!((s.project.coordinate_system, s.project.crs_from_first_layer), (None, true));
    // An empty code clears it, as null does.
    s.run("project.coordinateSystem", &json!({"crs": "2056"})).unwrap();
    s.run("project.coordinateSystem", &json!({"crs": " "})).unwrap();
    assert_eq!(s.project.coordinate_system, None);
}

#[test]
fn a_new_map_is_drawn_in_the_project_system_where_the_active_map_looks() {
    let mut s = Session::new(Project::default());
    s.run("map.new", &json!({"name": "Before"})).unwrap();
    assert_eq!(s.map().projection, rustgis_map::Projection::WebMercator, "without one, as before");
    s.run("map.zoomToExtent", &json!({"extent": [6.0, 45.8, 10.5, 47.8]})).unwrap();
    let centre = s.map().center_lonlat();
    s.run("project.coordinateSystem", &json!({"crs": "EPSG:2056"})).unwrap();
    // The maps already there keep theirs.
    assert_eq!(s.map().projection, rustgis_map::Projection::WebMercator);
    s.run("map.new", &json!({"name": "Swiss"})).unwrap();
    assert_eq!(s.map().projection.code(), "EPSG:2056");
    let at = s.map().center_lonlat();
    assert!((at.x - centre.x).abs() < 1e-6 && (at.y - centre.y).abs() < 1e-6, "{at:?} vs {centre:?}");
}

#[test]
fn a_new_map_in_a_system_a_map_cant_use_says_why() {
    let mut s = Session::new(Project::default());
    // ETRS89, in degrees.
    s.run("project.coordinateSystem", &json!({"crs": "EPSG:4258"})).unwrap();
    assert_eq!(s.run("info.project", &json!({})).unwrap()["coordinateSystem"]["mapsCanUse"], json!(false));
    let mark = s.notice_mark();
    s.run("map.new", &json!({"name": "Degrees"})).unwrap();
    assert_eq!(s.map().projection, rustgis_map::Projection::WebMercator);
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("Web Mercator") && t.contains("EPSG:4258")), "{said:?}");
}

#[test]
fn a_new_template_layer_is_held_in_the_project_system_and_edited_there() {
    let mut s = Session::new(Project::default());
    s.run("layer.template", &json!({"template": "points", "name": "Plain"})).unwrap();
    assert_eq!(s.map().layer_by_name("Plain").unwrap().dataset.coord_crs(), Crs::LonLat, "without one, as before");
    s.run("project.coordinateSystem", &json!({"crs": "EPSG:2056"})).unwrap();
    s.run("layer.template", &json!({"template": "points", "name": "Swiss"})).unwrap();
    let l = s.map().layer_by_name("Swiss").unwrap();
    assert_eq!((l.dataset.coord_crs(), l.dataset.crs), (LV95, Some(LV95)));
    // A point drawn at Bern's place is held in LV95 metres.
    s.map_mut().editing.settings.enabled = true;
    s.run("edit.addFeature", &json!({"layer": "Swiss", "geometry": {"type": "Point", "coordinates": [7.43863, 46.95108]}})).unwrap();
    let l = s.map().layer_by_name("Swiss").unwrap();
    let Some(rustgis_data::Geometry::Point(c)) = l.dataset.features.first().and_then(|f| f.geometry.clone()) else { panic!("no point") };
    assert!((c.x - 2_600_000.0).abs() < 5.0 && (c.y - 1_200_000.0).abs() < 5.0, "{c:?}");
    // Saved, it needs the native coordinates as any held layer does.
    let r = requires(&saved(&s));
    assert!(r.contains(&"native-coordinates".to_string()) && r.contains(&"project-crs".to_string()), "{r:?}");
}

/// A GeoPackage with a point at Bern in LV95, made in a project of that system.
fn lv95_file(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("rustgis-project-crs-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("bern.gpkg");
    let mut w = Session::new(Project::default());
    w.run("project.coordinateSystem", &json!({"crs": "EPSG:2056"})).unwrap();
    w.run("layer.template", &json!({"template": "points", "name": "Bern"})).unwrap();
    w.map_mut().editing.settings.enabled = true;
    w.run("edit.addFeature", &json!({"layer": "Bern", "geometry": {"type": "Point", "coordinates": [7.43863, 46.95108]}})).unwrap();
    w.run("share.exportLayer", &json!({"layer": "Bern", "path": path})).unwrap();
    (dir, path)
}

#[test]
fn the_first_layer_added_gives_its_system_when_asked() {
    let (dir, path) = lv95_file("first");
    // Off: nothing is taken.
    let mut s = Session::new(Project::default());
    s.run("project.coordinateSystem", &json!({"fromFirstLayer": false})).unwrap();
    s.run("layer.addData", &json!({"path": path, "name": "Off"})).unwrap();
    assert_eq!(s.project.coordinate_system, None);
    // On: the next layer added with a system of its own gives it, said, and Undo takes both back.
    s.run("project.coordinateSystem", &json!({"fromFirstLayer": true})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path, "name": "On"})).unwrap();
    assert_eq!(s.project.coordinate_system, Some(LV95));
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("EPSG:2056") && n.text.contains("'On'")), "{:?}", s.notices);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project.coordinate_system, None);
    assert!(s.map().layer_by_name("On").is_none());
    // Redo brings back the layer and the system the step set.
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(s.project.coordinate_system, Some(LV95));
    // Once set, a later layer doesn't change it.
    s.run("project.coordinateSystem", &json!({"crs": "EPSG:32632"})).unwrap();
    s.run("layer.addData", &json!({"path": path, "name": "Later"})).unwrap();
    assert_eq!(s.project.coordinate_system, Some(Crs::Epsg(32632)));
    std::fs::remove_dir_all(&dir).ok();
}

/// The map of a new project, empty and in Web Mercator, is drawn in the system its first layer
/// gives, so the layer is drawn as it is stored; Undo takes both back, and Redo brings them again.
#[test]
fn the_open_empty_map_is_drawn_in_the_system_the_first_layer_gives() {
    let (dir, path) = lv95_file("open-map");
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path, "name": "Bern"})).unwrap();
    assert_eq!(s.project.coordinate_system, Some(LV95));
    assert_eq!(s.map().projection.code(), "EPSG:2056");
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|n| n.contains("EPSG:2056") && n.contains("map 'Map' is now drawn in it")), "{said:?}");
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!((s.project.coordinate_system, s.map().projection.code()), (None, "mercator".to_string()));
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!((s.project.coordinate_system, s.map().projection.code()), (Some(LV95), "EPSG:2056".to_string()));
    std::fs::remove_dir_all(&dir).ok();
}

/// A map whose projection was chosen keeps it, and one already holding a layer in
/// longitude/latitude stays in Web Mercator; the project takes the system all the same.
#[test]
fn a_map_with_a_projection_chosen_or_a_layer_already_keeps_its_projection() {
    let (dir, path) = lv95_file("kept");
    let mut s = Session::new(Project::default());
    s.run("map.projection", &json!({"type": "robinson"})).unwrap();
    s.run("layer.addData", &json!({"path": path})).unwrap();
    assert_eq!(s.project.coordinate_system, Some(LV95));
    assert_eq!(s.map().projection.code(), "robinson");
    let mut s = Session::new(Project::default());
    s.run("layer.template", &json!({"template": "lines"})).unwrap();
    s.run("layer.addData", &json!({"path": path})).unwrap();
    assert_eq!((s.project.coordinate_system, s.map().projection.code()), (Some(LV95), "mercator".to_string()));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_layer_without_a_system_of_its_own_gives_none() {
    let mut s = Session::new(Project::default());
    s.run("project.coordinateSystem", &json!({"fromFirstLayer": true})).unwrap();
    // A template's layer is made in longitude/latitude with no system named.
    s.run("layer.template", &json!({"template": "lines"})).unwrap();
    assert_eq!(s.project.coordinate_system, None);
}

/// A feature layer whose file names WGS 84 (a Shapefile's `.prj`) is read in longitude/latitude
/// with no system of its own, as one that names none, so it gives none; a later projected layer
/// gives its system (docs/user-guide/maps.md).
#[test]
fn a_feature_layer_in_wgs84_gives_none_and_a_later_projected_one_gives_its_system() {
    let (dir, lv95) = lv95_file("wgs84-first");
    let shp = dir.join("places.shp");
    let mut w = Session::new(Project::default());
    w.run("layer.template", &json!({"template": "points", "name": "Places"})).unwrap();
    w.map_mut().editing.settings.enabled = true;
    w.run("edit.addFeature", &json!({"layer": "Places", "geometry": {"type": "Point", "coordinates": [7.43863, 46.95108]}})).unwrap();
    w.run("share.exportLayer", &json!({"layer": "Places", "path": shp})).unwrap();
    let prj = std::fs::read_to_string(dir.join("places.prj")).unwrap();
    assert!(prj.contains("WGS"), "the .prj names WGS 84: {prj}");
    // A new project: the layer in degrees gives no system and says nothing, and the map stays in
    // Web Mercator, which the projected layer added next doesn't change, as it holds one already.
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": shp})).unwrap();
    assert_eq!(s.project.coordinate_system, None);
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("coordinate system")), "{:?}", s.notices);
    s.run("layer.addData", &json!({"path": lv95, "name": "Bern"})).unwrap();
    assert_eq!((s.project.coordinate_system, s.map().projection.code()), (Some(LV95), "mercator".to_string()));
    std::fs::remove_dir_all(&dir).ok();
}

/// An ASCII grid of 4 × 3 cells at (x, y), 0.5 units a side.
fn grid(dir: &std::path::Path, name: &str, x: f64, y: f64, prj: Option<String>) -> std::path::PathBuf {
    let path = dir.join(format!("{name}.asc"));
    std::fs::write(&path, format!("ncols 4\nnrows 3\nxllcorner {x}\nyllcorner {y}\ncellsize 0.5\n1 2 3 4\n5 6 7 8\n9 10 11 12\n")).unwrap();
    if let Some(prj) = prj {
        std::fs::write(dir.join(format!("{name}.prj")), prj).unwrap();
    }
    path
}

#[test]
fn a_raster_in_wgs84_gives_none_and_one_that_names_its_system_gives_it() {
    let dir = std::env::temp_dir().join(format!("rustgis-project-crs-{}-grids", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = Session::new(Project::default());
    s.run("project.coordinateSystem", &json!({"fromFirstLayer": true})).unwrap();
    // No .prj, coordinates that look like degrees: WGS 84 assumed, so no system of its own.
    let assumed = grid(&dir, "assumed", 8.0, 46.0, None);
    s.run("layer.addData", &json!({"path": assumed})).unwrap();
    let l = s.map().layers.last().unwrap();
    assert!(l.raster.as_ref().unwrap().preview_ok("test fixture").unwrap().crs_assumed);
    assert_eq!(s.project.coordinate_system, None);
    // Naming WGS 84 gives none either, and says nothing: the ordinary first layer of a new project.
    let mark = s.notice_mark();
    let gt = rustgis_data::raster::GeoTransform { origin_x: 8.0, origin_y: 46.0, pixel_width: 0.5, pixel_height: -0.5 };
    let r = rustgis_data::raster::Raster::new(
        "wgs84",
        2,
        2,
        vec![vec![1.0, 2.0, 3.0, 4.0]],
        gt,
        Crs::LonLat,
        None,
        rustgis_data::raster::ColorHint::Gray,
        "Float32",
    )
    .unwrap();
    let wgs84 = dir.join("wgs84.tif");
    std::fs::write(&wgs84, rustgis_data::raster::geotiff::write(&r, 0).unwrap()).unwrap();
    s.run("layer.addData", &json!({"path": wgs84})).unwrap();
    assert!(!s.map().layer_by_name("wgs84").unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap().crs_assumed);
    assert_eq!(s.project.coordinate_system, None);
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("coordinate system")), "{:?}", s.notices);
    // With its .prj: LV95.
    let named = grid(&dir, "named", 2_600_000.0, 1_200_000.0, rustgis_data::raster::wkt::to_wkt(LV95));
    s.run("layer.addData", &json!({"path": named})).unwrap();
    assert_eq!(s.project.coordinate_system, Some(LV95));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_system_given_back_reads_as_the_same_system() {
    let mut s = Session::new(Project::default());
    // A WKT whose PROJ definition alone loses its grads, and an ESRI code.
    let grads = r#"GEOGCS["NTF (Paris)",DATUM["Nouvelle_Triangulation_Francaise_Paris",SPHEROID["Clarke 1880 (IGN)",6378249.2,293.466021293627,AUTHORITY["EPSG","7011"]],AUTHORITY["EPSG","6807"]],PRIMEM["Paris",2.33722917,AUTHORITY["EPSG","8903"]],UNIT["grad",0.0157079632679489,AUTHORITY["EPSG","9105"]]]"#;
    for given in [grads, "ESRI:102033", "EPSG:2056"] {
        let out = s.run("project.coordinateSystem", &json!({"crs": given})).unwrap();
        let first = s.project.coordinate_system.unwrap();
        s.run("project.coordinateSystem", &json!({"crs": null})).unwrap();
        s.run("project.coordinateSystem", &json!({"crs": out["crs"]})).unwrap();
        let again = s.project.coordinate_system.unwrap();
        assert_eq!((first.definition_text(), first.label()), (again.definition_text(), again.label()), "{given}");
    }
    let out = s.run("project.coordinateSystem", &json!({"crs": "ESRI:102033"})).unwrap();
    assert_eq!(out["crs"], "ESRI:102033");
}

#[test]
fn a_script_step_gives_the_system_to_the_steps_after_it() {
    let (dir, path) = lv95_file("script");
    let mut s = Session::new(Project::default());
    s.run("project.coordinateSystem", &json!({"fromFirstLayer": true})).unwrap();
    let script = format!("layer.addData {}\nmap.new {}", json!({"path": path}), json!({"name": "After"}));
    s.run("script.run", &json!({"script": script})).unwrap();
    assert_eq!(s.project.coordinate_system, Some(LV95));
    assert_eq!(s.map().projection.code(), "EPSG:2056", "the new map, made after the layer, is in it");
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project.coordinate_system, None, "one step with the script");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_raster_whose_pixels_land_between_commands_still_gives_its_system() {
    let mut s = Session::new(Project::default());
    s.run("project.coordinateSystem", &json!({"fromFirstLayer": true})).unwrap();
    let gt = rustgis_data::raster::GeoTransform { origin_x: 2_600_000.0, origin_y: 1_200_000.0, pixel_width: 10.0, pixel_height: -10.0 };
    let r = rustgis_data::raster::Raster::new(
        "dem",
        2,
        2,
        vec![vec![1.0; 4]],
        gt,
        LV95,
        None,
        rustgis_data::raster::ColorHint::Gray,
        "Float32",
    )
    .unwrap();
    // Added with its pixels still to come, as a raster read in place is.
    let spec = *s.registry.get("layer.addData").unwrap();
    let watch = crate::cmd::project::first_layer_watch(&s, &spec).unwrap();
    let mut layer = rustgis_map::RasterLayer::from_path(r, "dem.tif");
    let pixels = layer.data.take();
    s.map_mut().add_raster("dem", layer);
    crate::cmd::project::take_first_layer_system(&mut s, &watch);
    assert_eq!(s.project.coordinate_system, None);
    // Removed and brought back by Undo while waiting, it still waits.
    s.run("layer.remove", &json!({"layer": "dem"})).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project.coordinate_system, None);
    // Its pixels land while the map draws, between commands. A command that changes nothing
    // leaves the project as it is; the next that changes it finds the raster, unsaved and undone
    // with it.
    let id = s.map().layer_by_name("dem").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().data = pixels;
    s.mark_saved();
    s.run("map.zoomIn", &json!({})).unwrap();
    assert_eq!(s.project.coordinate_system, None);
    assert!(!s.dirty());
    s.run("project.rename", &json!({"name": "Swiss"})).unwrap();
    assert_eq!(s.project.coordinate_system, Some(LV95));
    assert!(s.dirty());
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project.coordinate_system, None);
}

#[test]
fn a_script_that_fails_after_taking_the_system_gives_it_back() {
    let (dir, path) = lv95_file("failing");
    let mut s = Session::new(Project::default());
    s.run("project.coordinateSystem", &json!({"fromFirstLayer": true})).unwrap();
    let script = format!("layer.addData {}\nlayer.remove {}", json!({"path": path}), json!({"layer": "No such layer"}));
    assert!(s.run("script.run", &json!({"script": script})).is_err());
    assert_eq!(s.project.coordinate_system, None);
    assert!(s.map().layers.is_empty());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_tool_output_gives_no_system_only_data_added_does() {
    let mut s = Session::new(Project::default());
    s.project.crs_from_first_layer = true;
    // With no raster waiting: only a command adding data looks.
    for (id, watched) in [
        ("gp.run", false),
        ("model.run", false),
        ("layer.template", false),
        ("project.rename", false),
        ("layer.addData", true),
        ("layer.addUrl", true),
        ("service.add", true),
        ("map.import", true),
        ("layer.paste", true),
        ("offline.open", true),
    ] {
        let spec = *s.registry.get(id).unwrap_or_else(|| panic!("{id} is a command"));
        assert_eq!(crate::cmd::project::first_layer_watch(&s, &spec).is_some(), watched, "{id}");
    }
}

#[test]
fn a_script_line_that_clears_the_system_isnt_undone_by_the_script() {
    let (dir, path) = lv95_file("cleared");
    let mut s = Session::new(Project::default());
    s.run("project.coordinateSystem", &json!({"fromFirstLayer": true})).unwrap();
    let script = format!("layer.addData {}\nproject.coordinateSystem {}", json!({"path": path}), json!({"crs": null}));
    s.run("script.run", &json!({"script": script})).unwrap();
    assert_eq!(s.project.coordinate_system, None, "the layer was looked at once, by its own line");
    std::fs::remove_dir_all(&dir).ok();
}

/// A Swiss raster added to the map with its pixels still to come, as one read in place is, by a
/// step adding data; its pixels, to land later.
fn waiting_raster(s: &mut Session) -> Option<rustgis_data::raster::LayerPixels> {
    let gt = rustgis_data::raster::GeoTransform { origin_x: 2_600_000.0, origin_y: 1_200_000.0, pixel_width: 10.0, pixel_height: -10.0 };
    let r = rustgis_data::raster::Raster::new(
        "dem",
        2,
        2,
        vec![vec![1.0; 4]],
        gt,
        LV95,
        None,
        rustgis_data::raster::ColorHint::Gray,
        "Float32",
    )
    .unwrap();
    let spec = *s.registry.get("layer.addData").unwrap();
    let watch = crate::cmd::project::first_layer_watch(s, &spec).unwrap();
    let mut layer = rustgis_map::RasterLayer::from_path(r, "dem.tif");
    let pixels = layer.data.take();
    s.map_mut().add_raster("dem", layer);
    crate::cmd::project::take_first_layer_system(s, &watch);
    pixels
}

fn land(s: &mut Session, pixels: Option<rustgis_data::raster::LayerPixels>) {
    let id = s.map().layer_by_name("dem").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().data = pixels;
}

#[test]
fn a_waiting_raster_taken_by_a_step_undone_or_rolled_back_is_still_to_be_found() {
    let mut s = Session::new(Project::default());
    s.run("project.coordinateSystem", &json!({"fromFirstLayer": true})).unwrap();
    let pixels = waiting_raster(&mut s);
    land(&mut s, pixels);
    // A script whose first line takes it, failing later, gives the project back as it was.
    let script = format!("project.rename {}\nlayer.remove {}", json!({"name": "A"}), json!({"layer": "No such layer"}));
    assert!(s.run("script.run", &json!({"script": script})).is_err());
    assert_eq!(s.project.coordinate_system, None);
    // An edit takes it; Undo gives it back, and the next edit takes it again.
    s.run("project.rename", &json!({"name": "B"})).unwrap();
    assert_eq!(s.project.coordinate_system, Some(LV95));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project.coordinate_system, None);
    s.run("project.rename", &json!({"name": "C"})).unwrap();
    assert_eq!(s.project.coordinate_system, Some(LV95));
}

#[test]
fn a_raster_already_in_the_project_isnt_added_by_the_next_data() {
    let mut s = Session::new(Project::default());
    // In the project before the option: its pixels still to come.
    let gt = rustgis_data::raster::GeoTransform { origin_x: 2_600_000.0, origin_y: 1_200_000.0, pixel_width: 10.0, pixel_height: -10.0 };
    let r = rustgis_data::raster::Raster::new(
        "old",
        2,
        2,
        vec![vec![1.0; 4]],
        gt,
        LV95,
        None,
        rustgis_data::raster::ColorHint::Gray,
        "Float32",
    )
    .unwrap();
    let mut layer = rustgis_map::RasterLayer::from_path(r, "old.tif");
    let pixels = layer.data.take();
    let id = s.map_mut().add_raster("old", layer);
    s.run("project.coordinateSystem", &json!({"fromFirstLayer": true})).unwrap();
    let point = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[7.4,46.9]}}]}"#;
    s.run("layer.addDataText", &json!({"fileName": "p.geojson", "text": point})).unwrap();
    s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().data = pixels;
    s.run("project.rename", &json!({"name": "Later"})).unwrap();
    assert_eq!(s.project.coordinate_system, None);
}

#[test]
fn a_raster_waiting_when_a_system_is_chosen_or_the_option_turned_off_gives_none_later() {
    for settle in [json!({"crs": "EPSG:32632"}), json!({"fromFirstLayer": false})] {
        let mut s = Session::new(Project::default());
        s.run("project.coordinateSystem", &json!({"fromFirstLayer": true})).unwrap();
        let pixels = waiting_raster(&mut s);
        s.run("project.coordinateSystem", &settle).unwrap();
        land(&mut s, pixels);
        s.run("project.coordinateSystem", &json!({"crs": null, "fromFirstLayer": true})).unwrap();
        s.run("project.rename", &json!({"name": "Later"})).unwrap();
        assert_eq!(s.project.coordinate_system, None, "{settle}");
    }
}

/// Points around Bern in longitude/latitude, with no system of their own (as a layer drawn in a
/// project without one is), and a number for interpolating.
fn bern_points(name: &str) -> rustgis_data::Dataset {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};
    let mut ds = Dataset::new(name, GeometryType::Point, vec![Field::new("v", FieldType::Double)]);
    for i in 0..3 {
        for j in 0..3 {
            let at = Coord::new(7.43 + 0.01 * f64::from(i), 46.94 + 0.01 * f64::from(j));
            ds.push(Some(Geometry::Point(at)), vec![Cell::Float(f64::from(i * 3 + j))]);
        }
    }
    assert_eq!((ds.coord_crs(), ds.crs), (Crs::LonLat, None));
    ds
}

/// Runs `cmd` and gives back what it said.
fn said(s: &mut Session, cmd: &str, p: &Value) -> Vec<String> {
    let mark = s.notice_mark();
    s.run(cmd, p).unwrap_or_else(|e| panic!("{cmd}: {e}"));
    s.notices_since(mark).iter().map(|n| n.text.clone()).collect()
}

#[test]
fn a_tool_output_made_in_longitude_latitude_is_held_in_the_project_system() {
    let mut s = Session::new(Project::default());
    s.map_mut().add_dataset(bern_points("Wells"));
    let buffer = |s: &mut Session, out: &str| {
        s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Wells", "distance": 50, "units": "Meters", "output": out}})).unwrap()
    };
    buffer(&mut s, "Plain");
    let plain = s.map().layer_by_name("Plain").unwrap().dataset.clone();
    assert_eq!((plain.coord_crs(), plain.crs), (Crs::LonLat, None), "without one, as before");
    s.run("project.coordinateSystem", &json!({"crs": "EPSG:2056"})).unwrap();
    buffer(&mut s, "Swiss");
    let swiss = &s.map().layer_by_name("Swiss").unwrap().dataset;
    assert_eq!((swiss.coord_crs(), swiss.crs), (LV95, Some(LV95)));
    // The same rings, converted: each vertex reads back where the lon/lat run put it (within a
    // centimetre, the inverse's).
    let back = swiss.in_lonlat().unwrap();
    for (a, b) in plain.features.iter().zip(back.features.iter()) {
        let (Some(rustgis_data::Geometry::Polygon(a)), Some(rustgis_data::Geometry::Polygon(b))) = (&a.geometry, &b.geometry) else {
            panic!("not polygons")
        };
        for (p, q) in a.iter().flatten().flatten().zip(b.iter().flatten().flatten()) {
            assert!((p.x - q.x).abs() < 1e-7 && (p.y - q.y).abs() < 1e-7, "{p:?} {q:?}");
        }
    }
    let first = swiss.features[0].geometry.as_ref().unwrap().extent();
    assert!((first.min_x - 2_599_250.0).abs() < 1_000.0 && (first.min_y - 1_198_900.0).abs() < 1_000.0, "{first:?}");
}

#[test]
fn a_tool_working_in_a_layers_own_system_keeps_it_in_a_project_of_another() {
    let mut s = Session::new(Project::default());
    let utm = Crs::Epsg(32632);
    let mut wells = bern_points("Wells");
    wells.hold_as(utm, Some(utm)).unwrap();
    s.map_mut().add_dataset(wells);
    s.run("project.coordinateSystem", &json!({"crs": "EPSG:2056"})).unwrap();
    s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Wells", "distance": 50, "units": "Meters", "output": "Out"}})).unwrap();
    let out = &s.map().layer_by_name("Out").unwrap().dataset;
    assert_eq!(out.coord_crs(), utm, "made in UTM and kept there, as its input");
}

#[test]
fn a_tool_output_the_project_system_cant_hold_stays_in_longitude_latitude_said() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    let mut s = Session::new(Project::default());
    let mut ds = Dataset::new("Arctic", GeometryType::Point, vec![]);
    ds.push(Some(Geometry::Point(Coord::new(10.0, 88.0))), vec![]);
    s.map_mut().add_dataset(ds);
    s.run("project.coordinateSystem", &json!({"crs": "EPSG:3857"})).unwrap();
    let out = said(&mut s, "gp.run", &json!({"tool": "featureToPoint", "params": {"input": "Arctic", "output": "Out"}}));
    let l = &s.map().layer_by_name("Out").unwrap().dataset;
    assert_eq!((l.coord_crs(), l.crs), (Crs::LonLat, None));
    // Exported, it is written in the project's system as an export into it is: at 85.05°, said.
    let path = std::env::temp_dir().join(format!("rustgis-project-crs-{}-arctic.gpkg", std::process::id()));
    let note = said(&mut s, "share.exportLayer", &json!({"layer": "Arctic", "path": path}));
    assert_eq!(rustgis_data::io::read_path(&path).unwrap().0.crs, Some(Crs::WebMercator));
    assert!(note.iter().any(|m| m.contains("written at 85.05°, where Web Mercator ends")), "{note:?}");
    assert!(note.iter().any(|m| m.contains("written in EPSG:3857, the project's coordinate system")), "{note:?}");
    let _ = std::fs::remove_file(&path);
    assert!(
        out.iter().any(|m| m
            == "Out is kept in longitude/latitude, not the project's EPSG:3857: feature 1 has a place that can't be held in EPSG:3857"),
        "{out:?}"
    );
}

#[test]
fn a_geocentric_project_system_leaves_outputs_in_longitude_latitude() {
    let mut s = Session::new(Project::default());
    s.map_mut().add_dataset(bern_points("Wells"));
    s.run("project.coordinateSystem", &json!({"crs": "EPSG:4978"})).unwrap();
    let out = said(&mut s, "gp.run", &json!({"tool": "featureToPoint", "params": {"input": "Wells", "output": "Out"}}));
    assert_eq!(s.map().layer_by_name("Out").unwrap().dataset.coord_crs(), Crs::LonLat);
    assert!(!out.iter().any(|m| m.contains("project's")), "{out:?}");
}

#[test]
fn a_grid_from_points_in_degrees_is_made_in_the_project_system() {
    let mut s = Session::new(Project::default());
    s.map_mut().add_dataset(bern_points("Samples"));
    let kde = json!({"tool": "kernelDensity", "params": {"input": "Samples", "radius": 500, "pixelSize": 50, "output": "Kde"}});
    // Without a system, Kernel Density asks for one; IDW makes its grid in degrees.
    assert!(s.run("gp.run", &kde).unwrap_err().contains("has no coordinate system"));
    s.run("gp.run", &json!({"tool": "idwInterpolation", "params": {"input": "Samples", "field": "v", "output": "Deg"}})).unwrap();
    assert_eq!(s.map().layer_by_name("Deg").unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap().crs, Crs::LonLat);
    s.run("project.coordinateSystem", &json!({"crs": "EPSG:2056"})).unwrap();
    let grid = |s: &Session, name: &str| {
        s.map().layer_by_name(name).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap()
    };
    let out = said(&mut s, "gp.run", &kde);
    assert_eq!(grid(&s, "Kde").crs, LV95);
    assert!(
        out.iter().any(|m| m.contains("the project's coordinate system") && m.contains("'Samples' has no coordinate system")),
        "{out:?}"
    );
    for (tool, name) in [("idwInterpolation", "Idw"), ("kriging", "Krig")] {
        let out =
            said(&mut s, "gp.run", &json!({"tool": tool, "params": {"input": "Samples", "field": "v", "pixelSize": 100, "output": name}}));
        let g = grid(&s, name);
        assert_eq!(g.crs, LV95, "{tool}");
        assert!((g.transform.origin_x - 2_599_000.0).abs() < 2_000.0, "{tool}: {:?}", g.transform);
        assert!(out.iter().any(|m| m.contains("the project's coordinate system")), "{tool}: {out:?}");
        // Asked for degrees by name, it is made in degrees.
        let deg = format!("{name}Deg");
        s.run("gp.run", &json!({"tool": tool, "params": {"input": "Samples", "field": "v", "crs": "EPSG:4326", "output": deg}})).unwrap();
        assert_eq!(grid(&s, &deg).crs, Crs::LonLat, "{tool}");
    }
    // The Geostatistical Wizard too, when Environments sets no system.
    let out = said(&mut s, "analysis.interpolate", &json!({"layer": "Samples", "field": "v", "cellSize": 100, "name": "Surface"}));
    assert_eq!(grid(&s, "Surface").crs, LV95);
    assert!(out.iter().any(|m| m.contains("the project's coordinate system")), "{out:?}");
}

#[test]
fn an_export_of_a_layer_with_no_system_takes_the_projects() {
    let dir = std::env::temp_dir().join(format!("rustgis-project-crs-{}-export", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = Session::new(Project::default());
    s.map_mut().add_dataset(bern_points("Wells"));
    let export = |s: &mut Session, file: &str| {
        let path = dir.join(file);
        let out = said(s, "share.exportLayer", &json!({"layer": "Wells", "path": path})).join("\n");
        (path, out)
    };
    let read = |path: &std::path::Path| rustgis_data::io::read_path(path).unwrap().0;
    let (plain, out) = export(&mut s, "plain.gpkg");
    assert_ne!(read(&plain).crs, Some(LV95), "without one, in WGS 84 as before");
    assert!(!out.contains("project's"), "{out}");
    s.run("project.coordinateSystem", &json!({"crs": "EPSG:2056"})).unwrap();
    let (swiss, out) = export(&mut s, "swiss.gpkg");
    let back = read(&swiss);
    assert_eq!(back.crs, Some(LV95));
    let Some(rustgis_data::Geometry::Point(c)) = back.in_lonlat().unwrap().features[0].geometry.clone() else { panic!("no point") };
    assert!((c.x - 7.43).abs() < 1e-7 && (c.y - 46.94).abs() < 1e-7, "{c:?}");
    assert!(out.contains("written in EPSG:2056, the project's coordinate system, as Wells has none of its own"), "{out}");
    // GeoJSON is longitude/latitude whatever the project's system, and says nothing of it.
    let (json_path, out) = export(&mut s, "wells.geojson");
    assert!(!out.contains("project's"), "{out}");
    assert_eq!(read(&json_path).coord_crs(), Crs::LonLat);
    // A layer with a system of its own keeps it.
    let id = s.map().layer_by_name("Wells").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().dataset.crs = Some(Crs::LonLat);
    let (own, out) = export(&mut s, "own.gpkg");
    assert_ne!(read(&own).crs, Some(LV95));
    assert!(!out.contains("project's"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Heights in an unknown vertical system aren't given the project's by an export nobody gave a
/// system (#6095), whole or read in place; one asked for is written, with its notice.
#[test]
fn an_export_does_not_give_unknown_heights_the_projects_vertical_system() {
    use rustgis_data::crs_block::CrsBlock;
    let dir = std::env::temp_dir().join(format!("rustgis-project-crs-{}-heights", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("wells.geojson");
    let wells = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"n":1},"geometry":{"type":"Point","coordinates":[5.387,52.155,3.5]}}]}"#;
    std::fs::write(&source, wells).unwrap();
    for stream in [false, true] {
        let mut s = Session::new(Project::default());
        s.run("project.coordinateSystem", &json!({"crs": "EPSG:7415"})).unwrap();
        s.run("layer.addData", &json!({"path": source, "stream": stream})).unwrap();
        let layer = &s.map().layers[0];
        assert_eq!(layer.is_streamed(), stream);
        let id = layer.id;
        let mut export = |asked: Option<&str>| {
            let path = dir.join(format!("{stream}-{}.gpkg", asked.is_some()));
            let mut params = json!({"layer": id, "path": path});
            if let Some(crs) = asked {
                params["crs"] = crs.into();
            }
            let out = said(&mut s, "share.exportLayer", &params).join("\n");
            let back = rustgis_data::io::read_path(&path).unwrap().0;
            assert_eq!(back.features.rows().next().unwrap().zm().unwrap().z(), Some(&[3.5][..]), "stream {stream}");
            (back.crs, back.crs_block, out)
        };
        let (crs, heights, out) = export(None);
        assert_eq!((crs, heights), (Crs::from_epsg(28992), Some(CrsBlock::unknown())), "stream {stream}: {out}");
        assert!(out.contains("x and y written in EPSG:28992") && out.contains("EPSG:7415"), "{out}");
        assert!(!out.contains("not converted"), "{out}");
        let (crs, heights, out) = export(Some("EPSG:7415"));
        assert_eq!((crs, heights), (Crs::from_epsg(7415), CrsBlock::of_epsg(5709)), "stream {stream}: {out}");
        assert!(out.contains("written as they are, not converted"), "{out}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The x and y notice applies whether a file can also name the heights or has to leave their
/// reference out. Only the latter gets a loss notice.
#[test]
fn the_default_horizontal_system_does_not_decide_whether_a_height_reference_is_kept() {
    use rustgis_data::crs_block::CrsBlock;
    use rustgis_data::loss::LossCode;
    let dir = std::env::temp_dir().join(format!("rustgis-project-crs-{}-vertical", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = Session::new(Project::default());
    s.run("project.coordinateSystem", &json!({"crs": "EPSG:7415"})).unwrap();
    let point = r#"{"type":"Feature","properties":{"n":1},"geometry":{"type":"Point","coordinates":[5.387,52.155,7.5]}}"#;
    s.run("layer.addDataText", &json!({"fileName": "point.geojson", "text": point})).unwrap();
    let navd = CrsBlock::of_epsg(5703).unwrap();
    for (name, block, lost) in
        [("named.gpkg", navd.clone(), false), ("named.shp", navd.clone(), true), ("ellipsoid.gpkg", CrsBlock::ellipsoidal(), true)]
    {
        s.map_mut().layers[0].dataset.crs_block = Some(block);
        let path = dir.join(name);
        let mark = s.notice_mark();
        s.run("share.exportLayer", &json!({"path": path})).unwrap();
        let notices = s.notices_since(mark);
        assert!(notices.iter().any(|n| n.text.contains("x and y written in EPSG:28992")), "{name}: {notices:?}");
        let losses = notices.iter().filter(|n| n.loss == Some(LossCode::DroppedVerticalCrs)).count();
        assert_eq!(losses, usize::from(lost), "{name}: {notices:?}");
        let (back, _) = rustgis_data::io::read_path(&path).unwrap();
        let expected = if lost { CrsBlock::unknown() } else { navd.clone() };
        assert!(back.crs_block.as_ref().unwrap().same_system(&expected), "{name}: {:?}", back.crs_block);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// A Cancel while a tool's output is converted into the project's system stops the run, which
/// adds nothing: stopped at each of its looks in turn, the last of which is the conversion's.
#[test]
fn a_cancel_while_an_output_is_converted_adds_nothing() {
    use rustgis_analysis::control::Control;
    let in_system = |crs: &str| {
        let mut s = Session::new(Project::default());
        s.map_mut().add_dataset(bern_points("Wells"));
        s.run("project.coordinateSystem", &json!({"crs": crs})).unwrap();
        s
    };
    let session = || in_system("EPSG:2056");
    let p = json!({"input": "Wells", "output": "Out"});
    let looked = |mut s: Session| {
        let counted = Control::cancelled_at_look(u64::MAX);
        crate::cmd::gp::run_tool_with(&mut s, "featureToPoint", &p, &counted).unwrap();
        (counted.looked(), s.map().layer_by_name("Out").unwrap().dataset.coord_crs())
    };
    let (looks, held) = looked(session());
    assert_eq!(held, LV95);
    // The conversion looks at Cancel too, on the run's own control.
    let (plain, _) = looked(in_system(""));
    assert!(looks > plain, "{looks} looks with the project's system, {plain} without");
    for n in 1..=looks {
        let mut t = session();
        let out = crate::cmd::gp::run_tool_with(&mut t, "featureToPoint", &p, &Control::cancelled_at_look(n));
        assert!(out.as_ref().is_err_and(|e| e.contains("cancelled")), "cancelled at look {n} of {looks}: {out:?}");
        assert!(t.map().layer_by_name("Out").is_none(), "look {n} of {looks}");
    }
}

/// Roads (a line) and Parcels (two named squares) around Bern in longitude/latitude.
fn bern_roads_and_parcels() -> [rustgis_data::Dataset; 2] {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};
    let mut roads = Dataset::new("Roads", GeometryType::Polyline, vec![]);
    let line = vec![Coord::new(7.43, 46.94), Coord::new(7.44, 46.945), Coord::new(7.45, 46.95)];
    roads.push(Some(Geometry::Line(vec![line])), vec![]);
    let mut parcels = Dataset::new("Parcels", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    for (i, x) in [7.43, 7.45].into_iter().enumerate() {
        let ring = vec![
            Coord::new(x, 46.94),
            Coord::new(x + 0.01, 46.94),
            Coord::new(x + 0.01, 46.95),
            Coord::new(x, 46.95),
            Coord::new(x, 46.94),
        ];
        parcels.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Cell::Text(format!("p{i}"))]);
    }
    [roads, parcels]
}

/// Shortest Route, Simulation and Convert Labels to Annotation make their layer from another in
/// longitude/latitude: in a project with a system, it is held in that system, as a tool's output
/// is; from a layer held in a projected system, in that one, as before.
#[test]
fn layers_made_from_another_in_longitude_latitude_take_the_project_system() {
    let made = |s: &Session, v: &Value| s.map().layer(v["layer"].as_u64().unwrap() as u32).unwrap().dataset.clone();
    let run = |s: &mut Session| {
        s.run("labels.enable", &json!({"layer": "Parcels", "on": true})).unwrap();
        let route = s
            .run("analysis.route", &json!({"layer": "Roads", "from": [7.4301, 46.9401], "to": [7.4499, 46.9499], "snapDistance": 100}))
            .unwrap();
        let simulated = s.run("analysis.simulate", &json!({"layer": "Parcels", "count": 3, "seed": 3})).unwrap();
        let annotation = s.run("labels.convert", &json!({"layer": "Parcels"})).unwrap();
        [made(s, &route), made(s, &simulated), made(s, &annotation)]
    };
    let session = |hold: Option<Crs>| {
        let mut s = Session::new(Project::default());
        for mut ds in bern_roads_and_parcels() {
            if let Some(c) = hold {
                ds.hold_as(c, Some(c)).unwrap();
            }
            s.map_mut().add_dataset(ds);
        }
        s
    };
    let plain = run(&mut session(None));
    for ds in &plain {
        assert_eq!((ds.coord_crs(), ds.crs), (Crs::LonLat, None), "{}: without a project system, as before", ds.name);
    }
    let mut s = session(None);
    s.run("project.coordinateSystem", &json!({"crs": "EPSG:2056"})).unwrap();
    let swiss = run(&mut s);
    for (ds, before) in swiss.iter().zip(&plain) {
        assert_eq!((ds.coord_crs(), ds.crs), (LV95, Some(LV95)), "{}", ds.name);
        // The same places, converted.
        let back = ds.in_lonlat().unwrap();
        assert_eq!(back.features.len(), before.features.len(), "{}", ds.name);
        for (a, b) in back.features.iter().zip(before.features.iter()) {
            let (mut pa, mut pb) = (Vec::new(), Vec::new());
            a.geometry.as_ref().unwrap().for_each_coord(|c| pa.push(c));
            b.geometry.as_ref().unwrap().for_each_coord(|c| pb.push(c));
            assert_eq!(pa.len(), pb.len());
            for (p, q) in pa.iter().zip(&pb) {
                assert!((p.x - q.x).abs() < 1e-7 && (p.y - q.y).abs() < 1e-7, "{}: {p:?} {q:?}", ds.name);
            }
        }
    }
    // From layers held in UTM, the layers stay in UTM in an LV95 project.
    let utm = Crs::Epsg(32632);
    let mut s = session(Some(utm));
    s.run("project.coordinateSystem", &json!({"crs": "EPSG:2056"})).unwrap();
    for ds in run(&mut s) {
        assert_eq!(ds.coord_crs(), utm, "{}", ds.name);
    }
}

/// A layer made from another that the project's system can't hold stays in longitude/latitude,
/// said once with its name; in a geocentric project system it stays there unsaid.
#[test]
fn a_layer_made_from_another_the_project_system_cant_hold_stays_in_longitude_latitude() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};
    let session = |crs: &str| {
        let mut s = Session::new(Project::default());
        let mut parcels = Dataset::new("Arctic", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
        let ring =
            vec![Coord::new(10.0, 87.0), Coord::new(11.0, 87.0), Coord::new(11.0, 88.0), Coord::new(10.0, 88.0), Coord::new(10.0, 87.0)];
        parcels.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Cell::Text("north".into())]);
        s.map_mut().add_dataset(parcels);
        s.run("project.coordinateSystem", &json!({"crs": crs})).unwrap();
        s
    };
    let mut s = session("EPSG:3857");
    let out = said(&mut s, "analysis.simulate", &json!({"layer": "Arctic", "count": 2, "seed": 1, "name": "Pts"}));
    let made = &s.map().layer_by_name("Pts").unwrap().dataset;
    assert_eq!(made.coord_crs(), Crs::LonLat);
    let note: Vec<&String> = out.iter().filter(|m| m.contains("kept in longitude/latitude")).collect();
    assert_eq!(note.len(), 1, "{out:?}");
    assert!(note[0].starts_with("Pts: kept in longitude/latitude, as it was made, not in the project's EPSG:3857: feature"), "{note:?}");
    assert_eq!(note[0].matches("Pts").count(), 1, "{note:?}");
    let mut s = session("EPSG:4978");
    let out = said(&mut s, "analysis.simulate", &json!({"layer": "Arctic", "count": 2, "seed": 1, "name": "Pts"}));
    assert_eq!(s.map().layer_by_name("Pts").unwrap().dataset.coord_crs(), Crs::LonLat);
    assert!(!out.iter().any(|m| m.contains("kept in")), "{out:?}");
}

/// A first layer in a system in degrees changes no map, so the notice doesn't say they are in Web
/// Mercator: one may be in a projection of its own (#5183).
#[test]
fn a_first_layer_in_degrees_says_maps_keep_their_projections() {
    let mut s = Session::new(Project::default());
    s.run("map.projection", &json!({"type": "robinson"})).unwrap();
    s.run("project.coordinateSystem", &json!({"fromFirstLayer": true})).unwrap();
    let spec = *s.registry.get("layer.addData").unwrap();
    let watch = crate::cmd::project::first_layer_watch(&s, &spec);
    let mut wells = rustgis_data::Dataset::new("wells", rustgis_data::GeometryType::Point, Vec::new());
    wells.crs = Some(Crs::Epsg(4267));
    let mark = s.notice_mark();
    crate::cmd::layer::add_dataset(&mut s, wells);
    crate::cmd::project::take_first_layer_system(&mut s, &watch.unwrap());
    assert_eq!(s.map().projection.code(), "robinson");
    let said: Vec<_> =
        s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.starts_with("The project's coordinate system")).collect();
    assert!(matches!(said.as_slice(), [t] if t.contains("maps keep their projections") && !t.contains("Web Mercator")), "{said:?}");
}

/// A raster of 2 × 2 pixels around Bern, in UTM zone 32 north.
#[cfg(not(target_arch = "wasm32"))]
fn utm_raster() -> rustgis_data::raster::Raster {
    let transform =
        rustgis_data::raster::GeoTransform { origin_x: 380_000.0, origin_y: 5_200_000.0, pixel_width: 10.0, pixel_height: -10.0 };
    let gray = rustgis_data::raster::ColorHint::Gray;
    rustgis_data::raster::Raster::new("scene", 2, 2, vec![vec![1.0, 2.0, 3.0, 4.0]], transform, Crs::Epsg(32632), None, gray, "Float32")
        .unwrap()
}

/// Adds the raster whose header gave `grid` as Add Data does on the desktop: drawn from its tiles
/// while its overview reads. Gives what lands the overview.
#[cfg(not(target_arch = "wasm32"))]
fn add_preview(s: &mut Session, grid: rustgis_data::raster::Raster) -> rustgis_map::raster::OverviewRead {
    let spec = *s.registry.get("layer.addData").unwrap();
    let watch = crate::cmd::project::first_layer_watch(s, &spec);
    let mut finish = None;
    let layer = rustgis_map::RasterLayer::opening_tiled("/nowhere/scene.tif".into(), grid, false, |done| finish = Some(done));
    s.map_mut().add_raster("scene", layer);
    if let Some(watch) = watch {
        crate::cmd::project::take_first_layer_system(s, &watch);
    }
    finish.unwrap()
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_raster_drawn_from_its_header_gives_its_system_before_the_layer_added_next() {
    let (dir, path) = lv95_file("preview");
    let mut s = Session::new(Project::default());
    s.run("project.coordinateSystem", &json!({"fromFirstLayer": true})).unwrap();
    let mark = s.notice_mark();
    let finish = add_preview(&mut s, utm_raster());
    s.run("layer.addData", &json!({"path": path})).unwrap();
    assert!(s.map().layer_by_name("scene").unwrap().raster.as_ref().unwrap().is_reading());
    assert_eq!(s.project.coordinate_system, Some(Crs::Epsg(32632)));
    // Its pixels landing change nothing, and it was said once, as it was added.
    finish(Ok((utm_raster(), false)));
    s.notice_landed_rasters();
    s.run("project.rename", &json!({"name": "Later"})).unwrap();
    assert_eq!(s.project.coordinate_system, Some(Crs::Epsg(32632)));
    let said: Vec<_> =
        s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.starts_with("The project's coordinate system")).collect();
    assert_eq!(
        said,
        [
            "The project's coordinate system is now EPSG:32632, from layer 'scene': map 'Map' is now drawn in it, new maps are drawn in it and new layers held in it"
        ]
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_raster_whose_header_says_no_system_waits_for_its_pixels() {
    let assumed = {
        let mut r = utm_raster();
        (r.crs, r.crs_assumed) = (Crs::LonLat, true);
        r
    };
    let unplaced = {
        let mut r = utm_raster();
        r.georeferenced = false;
        r
    };
    for (case, grid) in [("assumed", assumed), ("unplaced", unplaced)] {
        let mut s = Session::new(Project::default());
        s.run("project.coordinateSystem", &json!({"fromFirstLayer": true})).unwrap();
        let finish = add_preview(&mut s, grid);
        s.run("project.rename", &json!({"name": "Waiting"})).unwrap();
        assert_eq!(s.project.coordinate_system, None, "{case}");
        finish(Ok((utm_raster(), false)));
        s.notice_landed_rasters();
        s.run("project.rename", &json!({"name": "Landed"})).unwrap();
        assert_eq!(s.project.coordinate_system, Some(Crs::Epsg(32632)), "{case}");
    }
}

/// `raster.rotation` while the overview is read: the map leaves the layer out and says why, as it
/// does any turned layer drawn from its tiles, and the angle is there once the pixels land.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_rotation_set_on_a_raster_drawn_from_its_header_is_kept_when_its_pixels_land() {
    let mut s = Session::new(Project::default());
    let finish = add_preview(&mut s, utm_raster());
    assert_eq!(s.run("raster.rotation", &json!({"layer": "scene", "angle": 30})).unwrap(), json!({"angle": 30.0}));
    let view = crate::render::View { width: 64.0, height: 64.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
    let frame = crate::render::render(s.map_mut(), &view).unwrap();
    assert_eq!(frame.tile_errors, ["scene: its rotation is drawn once its overview has been read"]);
    finish(Ok((utm_raster(), false)));
    s.notice_landed_rasters();
    let rotation = |s: &Session| {
        let raster = s.map().layer_by_name("scene").unwrap().raster.as_ref().unwrap();
        assert!(raster.data.is_some());
        raster.style.rotation
    };
    assert_eq!(rotation(&s), 30.0);
    // Undo gives the layer back as it was before the rotation; its pixels have landed for it too.
    s.run("edit.undo", &Value::Null).unwrap();
    s.notice_landed_rasters();
    assert_eq!(rotation(&s), 0.0);
}

/// An explicit `map.projection` to Web Mercator is not overwritten when a pending raster lands
/// during that step, whether switching back from another projection or setting Web Mercator
/// directly; the project still takes the raster's coordinate system.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_explicit_projection_change_is_kept_when_a_pending_raster_lands() {
    let assumed = || {
        let mut r = utm_raster();
        (r.crs, r.crs_assumed) = (Crs::LonLat, true);
        r
    };
    for start_robinson in [true, false] {
        let mut s = Session::new(Project::default());
        let finish = add_preview(&mut s, assumed());
        if start_robinson {
            s.run("map.projection", &json!({"type": "robinson"})).unwrap();
        }
        finish(Ok((utm_raster(), false)));
        s.notice_landed_rasters();
        let out = s.run("map.projection", &json!({"type": "mercator"})).unwrap();
        assert_eq!(out["projection"], json!("mercator"), "start_robinson={start_robinson}");
        assert_eq!(s.map().projection.code(), "mercator", "start_robinson={start_robinson}");
        assert_eq!(s.project.coordinate_system, Some(Crs::Epsg(32632)), "start_robinson={start_robinson}");
    }
}

/// When an engineering drawing added to a separate map supplies the project's coordinate system,
/// an earlier Web Mercator map holding a pending geographic raster is not switched to the
/// engineering projection (#1971).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_pending_geographic_raster_map_stays_in_web_mercator_when_an_engineering_drawing_sets_the_project_system() {
    let mut assumed = utm_raster();
    (assumed.crs, assumed.crs_assumed) = (Crs::LonLat, true);
    let mut s = Session::new(Project::default());
    let _finish = add_preview(&mut s, assumed);
    let geo_map = s.project.active_map;
    let drawing = r#"{"type":"FeatureCollection","crs":{"type":"name","properties":{"name":"ENGINEERING"}},"features":[{"type":"Feature","properties":{"id":1},"geometry":{"type":"Point","coordinates":[10.0,20.0]}}]}"#;
    s.run("layer.addDataText", &json!({"fileName": "Section.geojson", "text": drawing})).unwrap();
    assert_eq!(s.project.coordinate_system, Some(Crs::Engineering));
    assert_ne!(s.project.active_map, geo_map);
    assert_eq!(s.map().projection, rustgis_map::Projection::Engineering);
    assert_eq!(s.project.maps[geo_map].projection, rustgis_map::Projection::WebMercator);
}

/// An imported project's layers come in through steps that add data, so the first gives a new
/// project its system; the map the import made keeps the projection the imported project gave it,
/// Web Mercator here, rather than following the layer's.
#[test]
fn an_imported_project_gives_its_first_layers_system_and_its_map_keeps_its_projection() {
    let (dir, path) = lv95_file("qgis");
    let qgs = format!(
        r#"<qgis version="3.42.0"><projectCrs><spatialrefsys><authid>EPSG:3857</authid></spatialrefsys></projectCrs>
        <projectlayers><maplayer type="vector"><id>b</id><datasource>{}</datasource><layername>Bern</layername><provider>ogr</provider></maplayer></projectlayers></qgis>"#,
        path.display()
    );
    let mut s = Session::new(Project::default());
    s.run("project.importQgis", &json!({"text": qgs})).unwrap();
    assert!(s.map().layer_by_name("Bern").is_some());
    assert_eq!((s.project.coordinate_system, s.map().projection.code()), (Some(LV95), "mercator".to_string()));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project.coordinate_system, None);
    std::fs::remove_dir_all(&dir).ok();
}

/// A map made by `map.new` inside a script (`script.run` or `CallKind::Script`) or a plugin's
/// shared transaction keeps Web Mercator when a later step adds the first layer that gives the
/// project its system.
#[test]
fn a_map_made_by_a_script_or_plugin_keeps_its_projection() {
    use crate::policy::{AgentAccess, Call, Effects, Revocation, Scope, Txn};
    use std::sync::Arc;

    struct Always;
    impl Revocation for Always {
        fn allows(&self, _: Effects) -> bool {
            true
        }
    }

    let (dir, path) = lv95_file("script-map");
    let script = format!("map.new {{\"name\":\"Extra\"}}\nlayer.addData {}", json!({"path": path}));

    // Registered `script.run`.
    let mut s = Session::new(Project::default());
    s.run("script.run", &json!({"script": script})).unwrap();
    assert_eq!((s.project.coordinate_system, s.map().projection.code()), (Some(LV95), "mercator".to_string()));

    // Non-registered `CallKind::Script` vehicle (enters `guarded` directly).
    let mut s = Session::new(Project::default());
    let agent = Scope::agent(AgentAccess::Full, true, "test", None, Arc::new(Always));
    s.run_scoped(agent, &Call::script(&script)).unwrap();
    assert_eq!((s.project.coordinate_system, s.map().projection.code()), (Some(LV95), "mercator".to_string()));

    // Plugin-style outer `guarded` transaction with `Txn::Shared` steps.
    let mut s = Session::new(Project::default());
    s.guarded("Plugin", true, |s| {
        let make = s.authorize("map.new", &json!({"name": "Extra"}))?;
        s.invoke(make, Txn::Shared)?;
        let add = s.authorize("layer.addData", &json!({"path": path}))?;
        s.invoke(add, Txn::Shared)
    })
    .unwrap();
    assert_eq!((s.project.coordinate_system, s.map().projection.code()), (Some(LV95), "mercator".to_string()));

    std::fs::remove_dir_all(&dir).ok();
}

/// Turning first-layer selection on partway through a script still protects maps created later in
/// that same script (by `map.new` or `project.importQgis`), even when the project already had a
/// coordinate system when the script started.
#[test]
fn enabling_first_layer_selection_mid_script_still_protects_maps_made_in_that_script() {
    let (dir, path) = lv95_file("mid-enable");
    let qgs = format!(
        r#"<qgis version="3.42.0"><projectCrs><spatialrefsys><authid>EPSG:3857</authid></spatialrefsys></projectCrs>
        <projectlayers><maplayer type="vector"><id>b</id><datasource>{}</datasource><layername>Bern</layername><provider>ogr</provider></maplayer></projectlayers></qgis>"#,
        path.display()
    );

    // `map.new` + `layer.addData` after enabling `fromFirstLayer` mid-script.
    let mut s = Session::new(Project::default());
    s.run("project.coordinateSystem", &json!({"crs": "EPSG:32632", "fromFirstLayer": false})).unwrap();
    let script = format!(
        "project.coordinateSystem {{\"crs\":null,\"fromFirstLayer\":true}}\nmap.new {{\"name\":\"Extra\"}}\nlayer.addData {}",
        json!({"path": path})
    );
    s.run("script.run", &json!({"script": script})).unwrap();
    assert_eq!((s.project.coordinate_system, s.map().projection.code()), (Some(LV95), "mercator".to_string()));

    // `project.importQgis` after enabling `fromFirstLayer` mid-script.
    let mut s = Session::new(Project::default());
    s.run("project.coordinateSystem", &json!({"crs": "EPSG:32632", "fromFirstLayer": false})).unwrap();
    let import_script =
        format!("project.coordinateSystem {{\"crs\":null,\"fromFirstLayer\":true}}\nproject.importQgis {}", json!({"text": qgs}));
    s.run("script.run", &json!({"script": import_script})).unwrap();
    assert_eq!((s.project.coordinate_system, s.map().projection.code()), (Some(LV95), "mercator".to_string()));

    std::fs::remove_dir_all(&dir).ok();
}

/// Replacing the project mid-script (`project.new`) resets the eligible map baseline to the new
/// project's own maps, so the outgoing project's CRS state never changes the successor's map
/// projection.
#[test]
fn a_new_project_made_mid_script_uses_its_own_default_map_regardless_of_outgoing_crs() {
    let (dir, path) = lv95_file("mid-new");
    let direct = format!("project.new {{}}\nlayer.addData {}", json!({"path": path}));
    let extra = format!("project.new {{}}\nmap.new {{\"name\":\"Extra\"}}\nlayer.addData {}", json!({"path": path}));

    for had_crs in [false, true] {
        // Fresh default map follows the first layer in either starting state.
        let mut s = Session::new(Project::default());
        if had_crs {
            s.run("project.coordinateSystem", &json!({"crs": "EPSG:32632"})).unwrap();
        }
        s.run("script.run", &json!({"script": direct})).unwrap();
        assert_eq!((s.project.coordinate_system, s.map().projection.code()), (Some(LV95), "EPSG:2056".to_string()), "had_crs={had_crs}");

        // A map added after `project.new` still keeps Web Mercator in either starting state.
        let mut s = Session::new(Project::default());
        if had_crs {
            s.run("project.coordinateSystem", &json!({"crs": "EPSG:32632"})).unwrap();
        }
        s.run("script.run", &json!({"script": extra})).unwrap();
        assert_eq!((s.project.coordinate_system, s.map().projection.code()), (Some(LV95), "mercator".to_string()), "had_crs={had_crs}");
    }

    std::fs::remove_dir_all(&dir).ok();
}
