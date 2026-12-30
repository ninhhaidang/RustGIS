//! A local engineering drawing (#1971): a cross-section in local metres has a map of its own,
//! with no basemap; tools that work in its plane take it, those that work on the globe refuse
//! it; it is measured and exported in its own metres; it is saved and reopened as it is.

use rustgis_data::raster::Crs;
use rustgis_data::{Geometry, GeometryType};
use rustgis_map::{Basemap, Projection};
use serde_json::{Value, json};

use crate::{Project, Session};

/// A directory of its own for a test's files, removed when dropped.
struct Dir(std::path::PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let path = std::env::temp_dir().join(format!("rustgis-engineering-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Dir(path)
    }

    fn file(&self, name: &str) -> String {
        self.0.join(name).display().to_string()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A geological section in local metres: a 100 m square far from y = 0, where Web Mercator's
/// plane, which the drawing is laid on, is stretched against the ellipsoid.
const SECTION: &str = r#"{"type":"FeatureCollection","crs":{"type":"name","properties":{"name":"ENGINEERING"}},"features":[{"type":"Feature","properties":{"n":1},"geometry":{"type":"Polygon","coordinates":[[[0,5000000],[100,5000000],[100,5000100],[0,5000100],[0,5000000]]]}}]}"#;

const PLACES: &str =
    r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[10,50]}}]}"#;

fn add(s: &mut Session, name: &str, text: &str) -> Value {
    s.run("layer.addDataText", &json!({"fileName": format!("{name}.geojson"), "text": text})).unwrap()
}

fn said_since(s: &Session, mark: u64) -> String {
    s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>().join("\n")
}

fn ring_of(s: &Session, layer: &str) -> Vec<rustgis_geom::Coord> {
    let l = s.map().layer_by_name(layer).unwrap();
    match l.dataset.features.geometry(0).as_deref() {
        Some(Geometry::Polygon(polys)) => polys[0][0].clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_engineering_drawing_takes_an_empty_map() {
    let mut s = Session::new(Project::default());
    let maps = s.project.maps.len();
    let mark = s.notice_mark();
    add(&mut s, "Section", SECTION);
    assert_eq!(s.project.maps.len(), maps);
    assert_eq!(s.map().projection, Projection::Engineering);
    assert_eq!(s.map().basemap, Basemap::Blank);
    assert!(!s.map().draws_world_outline());
    assert!(said_since(&s, mark).contains("local engineering drawing"), "{}", said_since(&s, mark));
    let l = s.map().layer_by_name("Section").unwrap();
    assert_eq!(l.dataset.coord_crs(), Crs::Engineering);
    assert_eq!(ring_of(&s, "Section")[2], rustgis_geom::Coord::new(100.0, 5_000_100.0));
}

/// An empty map's web basemap is a place on the globe: a drawing readied there leaves it out.
#[test]
fn an_engineering_drawing_takes_an_empty_map_without_its_web_basemap() {
    let mut s = Session::new(Project::default());
    let osm = rustgis_map::TileLayer::new("OSM", rustgis_map::TileKind::Raster, "https://tile.example/{z}/{x}/{y}.png");
    s.map_mut().tiles.push(osm);
    let maps = s.project.maps.len();
    add(&mut s, "Section", SECTION);
    assert_eq!((s.project.maps.len(), s.map().projection.clone()), (maps, Projection::Engineering));
    assert!(s.map().tiles.is_empty());
}

#[test]
fn engineering_and_georeferenced_layers_get_maps_of_their_own() {
    let mut s = Session::new(Project::default());
    s.run("project.sample", &json!({})).unwrap();
    let maps = s.project.maps.len();
    let mark = s.notice_mark();
    add(&mut s, "Section", SECTION);
    assert_eq!(s.project.maps.len(), maps + 1);
    assert_eq!(s.map().projection, Projection::Engineering);
    assert!(said_since(&s, mark).contains("added to a new map"), "{}", said_since(&s, mark));
    add(&mut s, "Places", PLACES);
    assert_eq!(s.project.maps.len(), maps + 2);
    assert_eq!(s.map().projection, Projection::WebMercator);
    assert!(s.map().layer_by_name("Places").is_some());
    assert!(s.undo());
    assert_eq!(s.project.maps.len(), maps + 1);
    // The engineering map can't be switched to a projection of the globe, nor a georeferenced map
    // to the engineering one.
    s.project.active_map = maps;
    assert!(s.run("map.projection", &json!({"type": "globe"})).unwrap_err().contains("local engineering drawing"));
    s.project.active_map = 0;
    assert!(s.run("map.projection", &json!({"type": "engineering"})).is_err());
}

#[test]
fn an_engineering_project_is_saved_and_reopened_as_it_is() {
    let dir = Dir::new("save");
    let path = dir.file("section.rgis");
    let mut s = Session::new(Project::default());
    add(&mut s, "Section", SECTION);
    s.run("project.saveAs", &json!({"path": path})).unwrap();
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let requires = saved["requires"].as_array().unwrap();
    assert!(requires.contains(&json!("engineering-crs")) && requires.contains(&json!("native-coordinates")), "{requires:?}");
    let ring = ring_of(&s, "Section");
    let mut again = Session::new(Project::default());
    again.run("project.open", &json!({"path": path})).unwrap();
    assert_eq!(again.map().projection, Projection::Engineering);
    assert_eq!(again.map().layer_by_name("Section").unwrap().dataset.coord_crs(), Crs::Engineering);
    assert_eq!(ring_of(&again, "Section"), ring);
}

#[test]
fn tools_work_on_an_engineering_drawing_in_its_plane_only() {
    let mut s = Session::new(Project::default());
    add(&mut s, "Section", SECTION);
    s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Section", "distance": 0.01}})).unwrap();
    let buffer = s.map().layers.iter().find(|l| l.name != "Section").unwrap();
    assert_eq!(buffer.dataset.coord_crs(), Crs::Engineering);
    // The processing extent of the drawing's map admits its features.
    s.run("gp.env", &json!({"extent": "full"})).unwrap();
    s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Section", "distance": 0.01, "output": "InExtent"}})).unwrap();
    assert_eq!(s.map().layer_by_name("InExtent").unwrap().feature_count(), Some(1));
    s.run("gp.env", &json!({"extent": null})).unwrap();
    // Its labels become annotation in its own metres.
    s.run("labels.field", &json!({"layer": "Section", "field": "n"})).unwrap();
    s.run("labels.enable", &json!({"layer": "Section", "on": true})).unwrap();
    let made = s.run("labels.convert", &json!({"layer": "Section", "name": "Notes"})).unwrap();
    assert_eq!(s.map().layer_by_name("Notes").map(|l| l.dataset.coord_crs()), Some(Crs::Engineering), "{made}");
    // A tool that works on the globe refuses it.
    let error =
        s.run("gp.run", &json!({"tool": "tabulateIntersection", "params": {"zones": "Section", "classes": "Section"}})).unwrap_err();
    assert!(error.contains("works on the globe"), "{error}");
    let error = s.run("gp.run", &json!({"tool": "calculateGeometry", "params": {"input": "Section"}})).unwrap_err();
    assert!(error.contains("Calculate Geometry measures it in metres"), "{error}");
    // Count Points measures what it summarizes on the ground.
    let error = s.run("gp.run", &json!({"tool": "countPoints", "params": {"polygons": "Section", "points": "Section"}})).unwrap_err();
    assert!(error.contains("works on the globe"), "{error}");
    let pegs = SECTION.replace(
        r#""Polygon","coordinates":[[[0,5000000],[100,5000000],[100,5000100],[0,5000100],[0,5000000]]]"#,
        r#""Point","coordinates":[0,5000000]"#,
    );
    add(&mut s, "Pegs", &pegs);
    let error = s.run("gp.run", &json!({"tool": "traceNetwork", "params": {"network": "Section", "starts": "Pegs"}})).unwrap_err();
    assert!(error.contains("works on the globe"), "{error}");
    // Nor is it combined with a layer that has a place on the globe (only a script could put
    // both on one map).
    let (places, _) = rustgis_data::io::read_geojson(PLACES, "Places").unwrap();
    s.map_mut().add_dataset(places);
    let error = s.run("gp.run", &json!({"tool": "clip", "params": {"input": "Section", "clip": "Places"}})).unwrap_err();
    assert!(error.contains("can't combine them"), "{error}");
}

/// Dissolve's line lengths are the drawing's own metres, not the ellipsoid's: the dissolved
/// line's, and the repeated piece's it says it dropped.
#[test]
fn dissolving_engineering_lines_measures_them_in_local_metres() {
    let mut s = Session::new(Project::default());
    let line = r#"{"type":"Feature","properties":{"n":1},"geometry":{"type":"LineString","coordinates":[[0,5000000],[300,5000400]]}}"#;
    let lines = format!(
        r#"{{"type":"FeatureCollection","crs":{{"type":"name","properties":{{"name":"ENGINEERING"}}}},"features":[{line},{line}]}}"#
    );
    add(&mut s, "Faults", &lines);
    let mark = s.notice_mark();
    s.run("gp.run", &json!({"tool": "dissolve", "params": {"input": "Faults"}})).unwrap();
    let out = s.map().layers.iter().find(|l| l.name != "Faults").unwrap();
    assert_eq!(out.dataset.coord_crs(), Crs::Engineering);
    let km = out.dataset.value(0, out.dataset.field_index("length_km").unwrap()).as_f64().unwrap();
    assert!((km - 0.5).abs() < 1e-9, "{km}");
    assert!(said_since(&s, mark).contains("dropped 0.500 km of repeated segments"), "{}", said_since(&s, mark));
}

/// A plugin's tool is given an engineering drawing in its own metres (#1971), and its result
/// lands on the drawing's map.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_plugin_tool_takes_an_engineering_drawing() {
    #[cfg(not(target_arch = "wasm32"))]
    if crate::tests::isolate_process_test("tests::engineering_crs::a_plugin_tool_takes_an_engineering_drawing") {
        return;
    }
    let pkg = rustgis_plugins::Package::from_zip(&rustgis_plugins::testing::package("eng-engineering-tool", &[])).unwrap();
    rustgis_plugins::load(pkg, "test").unwrap();
    let mut s = Session::new(Project::default());
    add(&mut s, "Section", SECTION);
    let mark = s.notice_mark();
    let ran = s.run("gp.run", &json!({"tool": "plugin:eng-engineering-tool/m", "params": {"input": "Section"}}));
    rustgis_plugins::unload("eng-engineering-tool");
    ran.unwrap();
    let made = &s.map().layer_by_name("Made").unwrap().dataset;
    assert_eq!((made.coord_crs(), made.crs), (Crs::Engineering, Some(Crs::Engineering)));
    // Its result names no system: taken in the drawing's metres, and said with the code.
    let said = s.notices_since(mark);
    assert!(said.iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::AssumedEngineeringCrs)), "{said:?}");
}

/// A georeferenced raster's layer file, added on a drawing's map before its raster is read, goes
/// to a map of its own.
#[test]
fn a_georeferenced_raster_layer_file_stays_off_an_engineering_drawing() {
    let dir = Dir::new("raster-file");
    let asc = dir.file("dem.asc");
    std::fs::write(&asc, "ncols 2\nnrows 2\nxllcorner 400000\nyllcorner 5000000\ncellsize 10\n1 2\n3 4\n").unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": asc, "crs": "EPSG:32633"})).unwrap();
    let file = dir.file("dem.rgislyr");
    s.run("layer.save", &json!({"layer": "dem", "path": file})).unwrap();
    s.run("map.new", &json!({"name": "Drawing"})).unwrap();
    add(&mut s, "Section", SECTION);
    assert_eq!(s.map().projection, Projection::Engineering);
    let drawing = s.project.active_map;
    s.run("layer.addLayerFile", &json!({"path": file})).unwrap();
    assert_ne!(s.project.active_map, drawing);
    // In the project's system, from the first layer added.
    assert_eq!(s.map().projection.code(), "EPSG:32633");
    assert_eq!(s.project.maps[drawing].layers.len(), 1);
}

/// A raster of `crs` named `name`, 2 × 2 cells of 1 m from (0, 2).
fn small_raster(name: &str, crs: Crs) -> rustgis_data::raster::Raster {
    let gt = rustgis_data::raster::GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
    let gray = rustgis_data::raster::ColorHint::Gray;
    rustgis_data::raster::Raster::new(name, 2, 2, vec![vec![1.0; 4]], gt, crs, None, gray, "Float32").unwrap()
}

/// A scan on a drawing's map placed by longitude/latitude would have a place on the globe on the
/// drawing's map: refused, the scan and the map left as they were.
#[test]
fn a_scan_on_an_engineering_map_is_not_placed_on_the_globe() {
    let mut s = Session::new(Project::default());
    add(&mut s, "Section", SECTION);
    let mut scan = small_raster("scan", Crs::LonLat);
    let bytes = rustgis_data::raster::geotiff::write(&scan, 0).unwrap();
    scan.georeferenced = false;
    crate::cmd::raster::add_raster(&mut s, "scan", rustgis_map::RasterLayer::from_bytes(scan, "scan.tif", bytes)).unwrap();
    assert_eq!(s.map().projection, Projection::Engineering);
    let points = json!({"layer": "scan", "points": [[0, 0, 10.0, 50.0], [2, 2, 10.1, 49.9]]});
    let e = s.run("raster.georeference", &points).unwrap_err();
    assert!(e.contains("can't show it placed by longitude/latitude"), "{e}");
    let scan = s.map().layer_by_name("scan").unwrap().raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
    assert!(!scan.georeferenced);
    assert_eq!(s.map().projection, Projection::Engineering);
    // Fitted to the view, it is placed in the drawing's metres, on the drawing's map.
    s.view_size = (800.0, 600.0);
    s.run("raster.georeference", &json!({"layer": "scan", "extent": "view"})).unwrap();
    let layer = s.map().layer_by_name("scan").unwrap();
    let scan = layer.raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
    assert!(scan.georeferenced);
    assert_eq!(scan.crs, Crs::Engineering);
    assert_eq!(crate::cmd::navigate::placed_system(layer), Some(Crs::Engineering));
    assert_eq!(s.map().projection, Projection::Engineering);
}

/// An unnamed warp must fit the current map before it can create or replace a file (#6201).
#[test]
fn a_warp_refused_by_the_map_leaves_the_file_and_scan_alone() {
    let dir = Dir::new("warp");
    for (drawing, why) in [(true, "can't show it placed by longitude/latitude"), (false, "this map shows layers with one")] {
        let mut s = Session::new(Project::default());
        add(&mut s, "base", if drawing { SECTION } else { PLACES });
        super::move_scan::add_scan(&mut s, 1);
        let map = s.project.active_map;
        let file = dir.file(if drawing { "new.tif" } else { "existing.tif" });
        let mut p = json!({
            "layer": "portrait", "transform": "affine", "path": file,
            "points": [[0, 0, 10, 22], [40, 0, 14, 22], [0, 20, 10, 20], [40, 20, 14, 20]]
        });
        if !drawing {
            p["pointsCrs"] = json!("ENGINEERING");
            std::fs::write(&file, b"earlier").unwrap();
        }
        let before = crate::cmd::imagery::raster(&s, &p, "test fixture").unwrap();
        let error = s.run("raster.georeference", &p).unwrap_err();
        assert!(error.contains(why), "{error}");
        if drawing {
            assert!(!std::path::Path::new(&file).try_exists().unwrap(), "the refused warp created a file");
        } else {
            assert!(std::fs::read(&file).unwrap() == b"earlier", "the refused warp replaced the file");
        }
        assert_eq!(crate::cmd::reads::read_ahead(&mut s, "raster.georeference", &p).err(), Some(error));
        assert_eq!(s.project.active_map, map);
        assert!(std::sync::Arc::ptr_eq(&before, &crate::cmd::imagery::raster(&s, &p, "test fixture").unwrap()));

        // A named result can go on its own map; a compatible replacement stays on this one.
        if drawing {
            p["name"] = json!("placed");
        } else {
            p["pointsCrs"] = json!(4326);
        }
        s.run("raster.georeference", &p).unwrap();
        assert_eq!(s.project.active_map != map, drawing);
        let layer = s.map().layer_by_name(if drawing { "placed" } else { "portrait" }).unwrap();
        assert_eq!(layer.raster.as_ref().unwrap().path.as_deref(), Some(file.as_str()));
        assert_eq!(rustgis_data::raster::read_path(std::path::Path::new(&file)).unwrap().crs, Crs::LonLat);
    }
}

/// A GeoPackage table in the undefined Cartesian system (srs_id -1) is read as a drawing now: one
/// an older version linked in place, as longitude/latitude, isn't reopened in place, where it would
/// be drawn on the globe, but says to add it again (#1971).
#[test]
fn a_linked_table_now_read_as_a_drawing_is_not_reopened_in_place() {
    let dir = std::env::temp_dir().join(format!("rustgis-engineering-linked-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("pts.gpkg");
    let mut pts = rustgis_data::Dataset::new("pts", GeometryType::Point, vec![]);
    pts.features.push_row(rustgis_data::Feature::new(1, Some(Geometry::Point(rustgis_geom::Coord::new(7.4, 47.0))), vec![]));
    rustgis_data::source::gpkg::write_in(&pts, &path, Crs::LonLat).unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path, "stream": true})).unwrap();
    let mut linked = s.map().layers.iter().find(|l| l.is_streamed()).expect("a linked layer").source.clone().unwrap();
    linked.open().unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("UPDATE gpkg_geometry_columns SET srs_id = -1; UPDATE gpkg_contents SET srs_id = -1;").unwrap();
    drop(db);
    let e = linked.reopen(&[]).unwrap_err();
    assert!(e.contains("local engineering drawing") && e.contains("Add Data"), "{e}");
    std::fs::remove_dir_all(&dir).ok();
}

/// An editable GeoPackage table an older version held as longitude/latitude that now reads as a
/// drawing (srs_id -1, #1971) isn't put on its map by Discard Edits or Reload Data: refused, the
/// layer as it was.
#[test]
fn an_editable_table_now_read_as_a_drawing_is_not_reloaded_onto_its_map() {
    let dir = std::env::temp_dir().join(format!("rustgis-engineering-editable-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("pts.gpkg");
    let mut pts = rustgis_data::Dataset::new("pts", GeometryType::Point, vec![]);
    pts.features.push_row(rustgis_data::Feature::new(1, Some(Geometry::Point(rustgis_geom::Coord::new(7.4, 47.0))), vec![]));
    rustgis_data::source::gpkg::write_in(&pts, &path, Crs::LonLat).unwrap();
    let mut s = Session::new(Project::default());
    s.run("gpkg.addLayer", &json!({"path": path, "table": "pts", "name": "P"})).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("UPDATE gpkg_geometry_columns SET srs_id = -1; UPDATE gpkg_contents SET srs_id = -1;").unwrap();
    drop(db);
    for (command, p) in [("gpkg.discardEdits", json!({"layer": "P"})), ("layer.reloadData", json!({"layer": "P"}))] {
        let e = s.run(command, &p).unwrap_err();
        assert!(e.contains("local engineering system") && e.contains("Add Data"), "{command}: {e}");
        assert_eq!(s.map().layer_by_name("P").unwrap().dataset.coord_crs(), Crs::LonLat, "{command}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Commands that take a place as longitude/latitude on the globe are refused on a drawing's map:
/// Mensuration and Buffer Point.
#[test]
fn lonlat_places_are_refused_on_an_engineering_map() {
    let mut s = Session::new(Project::default());
    add(&mut s, "Section", SECTION);
    let measure = json!({"kind": "distance", "points": [[0.0, 0.0], [0.001, 0.0]]});
    assert!(s.run("raster.measure", &measure).unwrap_err().contains("Mensuration works on the globe"));
    let buffer = json!({"lon": 0.0, "lat": 0.0, "distance": 10});
    assert!(s.run("gp.bufferPoint", &buffer).unwrap_err().contains("Buffer Point works on the globe"));
}

/// Web tiles added on a drawing's map go to a map of their own, which has a place on the globe.
#[test]
fn tiles_added_on_an_engineering_map_go_to_a_map_of_their_own() {
    let mut s = Session::new(Project::default());
    add(&mut s, "Section", SECTION);
    let drawing = s.project.active_map;
    s.run("map.addTiles", &json!({"url": "https://tile.example/{z}/{x}/{y}.png", "name": "Streets"})).unwrap();
    assert_ne!(s.project.active_map, drawing);
    assert_eq!(s.map().projection, Projection::WebMercator);
    assert_eq!(s.map().tiles.len(), 1);
    assert!(s.project.maps[drawing].tiles.is_empty());
}

/// A tile layer's mask (#2530) names a polygon layer of the map the tiles go to, which a drawing's
/// map isn't: the call is refused, adding neither the tiles nor a map.
#[test]
fn tiles_added_on_an_engineering_map_take_no_mask_from_the_drawing() {
    let mut s = Session::new(Project::default());
    add(&mut s, "Section", SECTION);
    let (drawing, maps) = (s.project.active_map, s.project.maps.len());
    let masked = json!({"url": "https://tile.example/{z}/{x}/{y}.png", "name": "Streets", "mask": "Section"});
    assert_eq!(
        s.run("map.addTiles", &masked).unwrap_err().to_string(),
        "no polygon layer 'Section' on the map the tile layer goes to: web tiles don't share a map with a local engineering drawing"
    );
    assert_eq!((s.project.active_map, s.project.maps.len()), (drawing, maps));
    assert!(s.map().tiles.is_empty());
}

/// On a drawing's map, a service layer's mask (#2530) is refused for what is true of it: a feature
/// layer is no map tiles, and map tiles go to a map of their own.
#[test]
fn a_service_layer_on_an_engineering_map_is_refused_its_mask_for_what_it_is() {
    const WMS: &str = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
<Service><Title>Test WMS</Title></Service>
<Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://maps.example.com/wms?"/></Get></HTTP></DCPType></GetMap></Request>
<Layer><Title>Root</Title><CRS>EPSG:3857</CRS><Layer><Name>roads</Name><Title>Roads</Title></Layer></Layer></Capability></WMS_Capabilities>"#;
    const WFS: &str = r#"<WFS_Capabilities version="2.0.0"><OperationsMetadata><Operation name="GetFeature"><DCP><HTTP><Get href="https://maps.example.com/wfs?"/></HTTP></DCP></Operation></OperationsMetadata><FeatureTypeList><FeatureType><Name>roads</Name><Title>Roads</Title></FeatureType></FeatureTypeList></WFS_Capabilities>"#;
    let mut s = Session::new(Project::default());
    add(&mut s, "Section", SECTION);
    let (drawing, maps, layers) = (s.project.active_map, s.project.maps.len(), s.map().layers.len());
    let wfs = json!({"url": "https://maps.example.com/wfs", "layer": "roads", "text": WFS, "mask": "Section"});
    assert_eq!(
        s.run("service.add", &wfs).unwrap_err().to_string(),
        "mask is only supported for a layer added as map tiles, such as a WMS, WMTS, OGC API map tiles or map service layer"
    );
    let wms = json!({"url": "https://maps.example.com/wms", "layer": "roads", "text": WMS, "mask": "Section"});
    assert_eq!(
        s.run("service.add", &wms).unwrap_err().to_string(),
        "no polygon layer 'Section' on the map the tile layer goes to: web tiles don't share a map with a local engineering drawing"
    );
    assert_eq!((s.project.active_map, s.project.maps.len(), s.map().layers.len()), (drawing, maps, layers));
    assert!(s.map().tiles.is_empty());
}

/// Profiles and Line Of Sight read the ground along lines of longitude/latitude, measured on the
/// ellipsoid: refused on a raster drawing, as on the globe it has no place.
#[test]
fn ground_along_lines_is_refused_on_an_engineering_raster() {
    let mut s = Session::new(Project::default());
    crate::cmd::raster::add_raster(
        &mut s,
        "dem",
        rustgis_map::RasterLayer::from_path(small_raster("dem", Crs::Engineering), "/nonexistent/dem.tif"),
    )
    .unwrap();
    let sight = json!({"layer": "dem", "from": [0.000001, 0.000001], "to": [0.00001, 0.00001]});
    let e = s.run("analysis.lineOfSight", &sight).unwrap_err();
    assert!(e.contains("Line Of Sight works on the globe, where dem, a local engineering drawing"), "{e}");
}

/// A raster read in place (a web address's) has a place on the globe: added on a drawing's map,
/// it goes to a map of its own before it is read.
#[test]
fn a_raster_read_in_place_stays_off_an_engineering_drawing() {
    let mut s = Session::new(Project::default());
    add(&mut s, "Section", SECTION);
    let drawing = s.project.active_map;
    let raster = rustgis_map::RasterLayer::unread_in_place("https://tile.example/dem.tif");
    crate::cmd::raster::add_file_raster(&mut s, "dem", raster, Some(false), None).unwrap();
    assert_ne!(s.project.active_map, drawing);
    assert_eq!(s.map().projection, Projection::WebMercator);
    assert!(s.map().layer_by_name("dem").is_some());
}

/// What would give a drawing a place on the globe is refused: a position, a grid, a tool's
/// result made in longitude/latitude from it.
#[test]
fn an_engineering_drawing_is_given_no_place_on_the_globe() {
    let dir = Dir::new("globe");
    let mut s = Session::new(Project::default());
    add(&mut s, "Section", SECTION);
    assert!(s.run("map.convertPosition", &json!({"x": 10, "y": 5000000})).unwrap_err().contains("local engineering drawing"));
    let camera = s.run("map.camera", &Value::Null).unwrap();
    assert!(camera["lon"].is_null() && camera["lat"].is_null(), "{camera}");
    let walked = s.run("map.walk", &json!({"forward": 1})).unwrap();
    assert!(walked["lon"].is_null() && walked["lat"].is_null(), "{walked}");
    let info = s.run("info.project", &Value::Null).unwrap();
    assert!(info["center"].is_null() && info["extent"].is_null(), "{info}");
    let section = &info["layers"][0];
    assert_eq!((section["extent"].clone(), section["localExtent"].clone()), (Value::Null, json!([0.0, 5000000.0, 100.0, 5000100.0])));
    assert!(!s.map().graticule);
    assert!(s.run("map.graticule", &json!({"on": true})).is_err());
    // Its colour alone changes nothing drawn: allowed.
    s.run("map.graticule", &json!({"color": "#336699"})).unwrap();
    assert!(s.run("map.body", &json!({"name": "mars"})).is_err());
    let around = json!({"lon": 0.0, "lat": 45.0, "radius": 100.0});
    assert!(s.run("analysis.neighborhood", &around).unwrap_err().contains("no place"));
    let camera = s.map().camera;
    assert!(s.run("map.goToLink", &json!({"url": "https://example.com/#12/48.2/16.4"})).unwrap_err().contains("no place on the globe"));
    let bookmarks = json!({"format": 1, "bookmarks": [{"name": "Vienna", "lon": 16.4, "lat": 48.2, "res": 10.0}]}).to_string();
    assert!(s.run("bookmark.import", &json!({"text": bookmarks})).unwrap_err().contains("no place on the globe"));
    assert_eq!((s.map().camera.center, s.map().bookmarks.len()), (camera.center, 0));
    let asc = dir.file("dem.asc");
    std::fs::write(&asc, "ncols 3\nnrows 3\nxllcorner 0\nyllcorner 5000000\ncellsize 10\n1 2 3\n4 -9999 6\n7 8 9000\nNODATA_value -9999\n")
        .unwrap();
    s.run("layer.addData", &json!({"path": asc, "crs": "ENGINEERING"})).unwrap();
    let error = s.run("gp.run", &json!({"tool": "checkDem", "params": {"input": "dem"}})).unwrap_err();
    assert!(error.contains("no place on the globe"), "{error}");
}

/// A drawing's file added whole is recorded, for its file's changes, in its own metres.
#[test]
fn an_engineering_file_is_added_and_recorded_in_its_metres() {
    let dir = Dir::new("added");
    let path = dir.file("section.geojson");
    std::fs::write(&path, SECTION).unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path})).unwrap();
    let l = s.map().layer_by_name("section").unwrap();
    assert_eq!((l.dataset.coord_crs(), s.map().projection.clone()), (Crs::Engineering, Projection::Engineering));
    let record = l.synced.clone().expect("the file is recorded");
    assert_eq!(record.digest_of(&l.dataset).unwrap(), record.digest());
}

/// A drawing in a file read in place is read whole, in its own metres; an ENGINEERING project
/// default holds new empty layers in it, and a unitless LOCAL_CS typed for it is said.
#[test]
fn an_engineering_file_is_read_whole_and_new_layers_take_the_project_system() {
    let dir = Dir::new("whole");
    let path = dir.file("section.geojson");
    std::fs::write(&path, SECTION).unwrap();
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path, "stream": true})).unwrap();
    let l = s.map().layer_by_name("section").unwrap();
    assert!(!l.is_streamed());
    assert_eq!(l.dataset.coord_crs(), Crs::Engineering);
    assert!(said_since(&s, mark).contains("read whole"), "{}", said_since(&s, mark));
    // A layer with a place on the globe read in place goes to a map of its own.
    let places = dir.file("places.geojson");
    std::fs::write(&places, PLACES).unwrap();
    let maps = s.project.maps.len();
    s.run("layer.addData", &json!({"path": places, "stream": true})).unwrap();
    assert_eq!((s.project.maps.len(), s.map().projection.clone()), (maps + 1, Projection::WebMercator));
    assert!(s.map().layer_by_name("places").is_some_and(|l| l.is_streamed()));
    s.project.active_map = maps - 1;
    let mark = s.notice_mark();
    s.run("project.coordinateSystem", &json!({"crs": r#"LOCAL_CS["Site"]"#})).unwrap();
    let said = s.notices_since(mark);
    assert!(said.iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::AssumedEngineeringCrs)), "{said:?}");
    s.run("layer.template", &json!({"template": "points", "name": "Pegs"})).unwrap();
    assert_eq!(s.map().layer_by_name("Pegs").unwrap().dataset.coord_crs(), Crs::Engineering);
}

/// Gridded in its own metres, an engineering drawing stays one: not gridded in degrees, nor
/// written as web map tiles.
#[test]
fn an_engineering_grid_stays_off_the_globe() {
    let mut s = Session::new(Project::default());
    let wells = r#"{"type":"FeatureCollection","crs":{"type":"name","properties":{"name":"ENGINEERING"}},"features":[
        {"type":"Feature","properties":{"v":1},"geometry":{"type":"Point","coordinates":[0,5000000]}},
        {"type":"Feature","properties":{"v":2},"geometry":{"type":"Point","coordinates":[100,5000100]}}]}"#;
    add(&mut s, "Wells", wells);
    let idw = json!({"tool": "idwInterpolation", "params": {"input": "Wells", "field": "v", "pixelSize": 10, "crs": "EPSG:4326"}});
    assert!(s.run("gp.run", &idw).unwrap_err().contains("local engineering system"));
    let dir = Dir::new("tiles");
    let asc = dir.file("grid.asc");
    std::fs::write(&asc, "ncols 2\nnrows 2\nxllcorner 0\nyllcorner 5000000\ncellsize 10\n1 2\n3 4\n").unwrap();
    s.run("layer.addData", &json!({"path": asc, "crs": "ENGINEERING"})).unwrap();
    let grid = s.map().layer_by_name("grid").unwrap();
    assert_eq!(grid.raster.as_ref().unwrap().preview_ok("test fixture").unwrap().crs, Crs::Engineering);
    let tiles =
        json!({"tool": "rasterToPmtiles", "params": {"input": "grid", "minZoom": 0, "maxZoom": 2, "output": dir.file("grid.pmtiles")}});
    assert!(s.run("gp.run", &tiles).unwrap_err().contains("no place on the globe"));
}

/// Copied, an engineering drawing's features are text in its own metres that pastes back where
/// it was; they don't paste into a layer with a place on the globe.
#[test]
fn copied_engineering_features_keep_their_metres() {
    let mut s = Session::new(Project::default());
    add(&mut s, "Section", SECTION);
    let id = s.map().layer_by_name("Section").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().selection = vec![0];
    let text = s.run("edit.copy", &Value::Null).unwrap()["text"].as_str().unwrap().to_string();
    let (back, _) = rustgis_data::io::read_geojson(&text, "Back").unwrap();
    assert_eq!(back.coord_crs(), Crs::Engineering);
    s.run("edit.paste", &json!({"layer": id, "text": text})).unwrap();
    assert_eq!(s.map().layer(id).unwrap().dataset.features.len(), 2);
    add(&mut s, "Places", PLACES);
    let places = s.map().layer_by_name("Places").unwrap().id;
    assert!(s.run("edit.paste", &json!({"layer": places, "text": text})).unwrap_err().contains("local engineering system"));
    assert!(s.run("edit.paste", &json!({"layer": places})).unwrap_err().contains("local engineering system"));
    // The operations every paste path converts by (a surface read too) refuse the line.
    for (from, own) in [(Crs::Engineering, Crs::LonLat), (Crs::Engineering, Crs::WebMercator), (Crs::LonLat, Crs::Engineering)] {
        assert!(crate::cmd::clipboard_source::operations(from, own).is_err(), "{from:?} -> {own:?}");
    }
    assert!(crate::cmd::clipboard_source::operations(Crs::Engineering, Crs::Engineering).is_ok_and(|o| o.is_empty()));
}

/// Whichever way a layer arrives, a drawing and a layer with a place on the globe never share a
/// map: a layer file, pasted layers, Define Projection, the globe view.
#[test]
fn every_way_onto_a_map_keeps_engineering_drawings_apart() {
    let dir = Dir::new("ways");
    let mut s = Session::new(Project::default());
    s.run("project.sample", &json!({})).unwrap();
    let world = s.project.active_map;
    add(&mut s, "Section", SECTION);
    let drawing = s.project.active_map;
    assert!(s.run("map.viewMode", &json!({"mode": "global"})).unwrap_err().contains("local engineering drawing"));
    // Tiles that are data have a place on the globe: a map holding them isn't made a drawing's.
    s.project.active_map = world;
    let overlay = rustgis_map::TileLayer::new("Parcels", rustgis_map::TileKind::PmTiles, "https://tile.example/parcels.pmtiles");
    s.run("map.new", &json!({"name": "Overlay"})).unwrap();
    s.map_mut().tiles.push(overlay);
    assert!(s.run("map.projection", &json!({"type": "engineering"})).is_err());
    assert_eq!(s.map().tiles.len(), 1);
    s.project.active_map = drawing;
    // A layer file of the drawing, added on the world map, goes to a map of its own.
    let file = dir.file("section.rgislyr");
    s.run("layer.save", &json!({"layer": "Section", "path": file})).unwrap();
    s.project.active_map = world;
    let maps = s.project.maps.len();
    s.run("layer.addLayerFile", &json!({"path": file})).unwrap();
    assert_eq!((s.project.maps.len(), s.map().projection.clone()), (maps + 1, Projection::Engineering));
    // Pasted onto the world map, refused; onto a new, empty map, the map becomes the drawing's.
    s.project.active_map = drawing;
    s.run("layer.copy", &json!({"layer": "Section"})).unwrap();
    s.project.active_map = world;
    assert!(s.run("layer.paste", &Value::Null).unwrap_err().contains("local engineering drawing"));
    s.run("map.new", &json!({"name": "Empty"})).unwrap();
    s.run("layer.paste", &Value::Null).unwrap();
    assert_eq!(s.map().projection, Projection::Engineering);
    // Given a place on the globe, the drawing alone on its map takes the map with it; among
    // others it is refused.
    s.run("layer.defineProjection", &json!({"layer": "Section", "crs": "EPSG:32633"})).unwrap();
    assert_ne!(s.map().projection, Projection::Engineering);
    s.project.active_map = world;
    let error = s.run("layer.defineProjection", &json!({"layer": "Cities", "crs": "ENGINEERING"})).unwrap_err();
    assert!(error.contains("of the other kind"), "{error}");
    assert!(s.run("select.byRadius", &json!({"lon": 0, "lat": 0, "radius": 10})).is_ok());
    s.project.active_map = drawing;
    assert!(s.run("select.byRadius", &json!({"lon": 0, "lat": 0, "radius": 10})).unwrap_err().contains("Select Layer By Location"));
}

#[test]
fn calculate_geometry_measures_an_engineering_drawing_in_local_metres() {
    let mut s = Session::new(Project::default());
    add(&mut s, "Section", SECTION);
    s.run("edit.enable", &json!({"on": true})).unwrap();
    let area = json!({"layer": "Section", "field": "a", "create": true, "property": "area", "unit": "m2", "scope": "all"});
    let reply = s.run("edit.calculateGeometry", &area).unwrap();
    assert_eq!(reply["unplaced"], 0);
    let ds = &s.map().layer_by_name("Section").unwrap().dataset;
    let a = ds.value(0, ds.field_index("a").unwrap()).as_f64().unwrap();
    assert!((a - 10_000.0).abs() < 1e-6, "{a}");
    // The field calculator's $area too, with no pole to make it ambiguous.
    s.run("edit.addField", &json!({"layer": "Section", "name": "e", "type": "Double"})).unwrap();
    s.run("edit.calculateField", &json!({"layer": "Section", "field": "e", "expression": "$area"})).unwrap();
    let ds = &s.map().layer_by_name("Section").unwrap().dataset;
    assert_eq!(ds.value(0, ds.field_index("e").unwrap()).as_f64(), Some(10_000.0));
    let again = json!({"epsg": 32633, "overwrite": true, "create": false, "field": "a", "layer": "Section", "property": "area", "unit": "m2", "scope": "all"});
    assert!(s.run("edit.calculateGeometry", &again).unwrap_err().contains("local engineering system"));
    // A point's X in its own metres; in degrees it has none.
    let wells = SECTION.replace(
        r#""Polygon","coordinates":[[[0,5000000],[100,5000000],[100,5000100],[0,5000100],[0,5000000]]]"#,
        r#""Point","coordinates":[250.5,-40.25]"#,
    );
    add(&mut s, "Wells", &wells);
    let x =
        |unit: &str| json!({"layer": "Wells", "field": format!("x_{unit}"), "create": true, "property": "x", "unit": unit, "scope": "all"});
    assert!(s.run("edit.calculateGeometry", &x("deg")).unwrap_err().contains("no place on the globe"));
    s.run("edit.calculateGeometry", &x("projected")).unwrap();
    let ds = &s.map().layer_by_name("Wells").unwrap().dataset;
    assert_eq!(ds.value(0, ds.field_index("x_projected").unwrap()).as_f64(), Some(250.5));
    // An empty drawing geometry measures as null, matching the georeferenced path.
    add(
        &mut s,
        "EmptyLines",
        r#"{"type":"FeatureCollection","crs":{"type":"name","properties":{"name":"ENGINEERING"}},"features":[{"type":"Feature","properties":{},"geometry":{"type":"LineString","coordinates":[]}}]}"#,
    );
    s.run(
        "edit.calculateGeometry",
        &json!({"layer": "EmptyLines", "field": "len_m", "create": true, "property": "length", "unit": "m", "scope": "all"}),
    )
    .unwrap();
    let empty_ds = &s.map().layer_by_name("EmptyLines").unwrap().dataset;
    assert_eq!(empty_ds.value(0, empty_ds.field_index("len_m").unwrap()), &rustgis_data::Value::Null);
}

#[test]
fn an_engineering_drawing_exports_only_where_it_keeps_its_metres() {
    let dir = Dir::new("export");
    let mut s = Session::new(Project::default());
    add(&mut s, "Section", SECTION);
    let error = s.run("share.exportLayer", &json!({"layer": "Section", "path": dir.file("s.geojson")})).unwrap_err();
    assert!(error.contains("GeoPackage, Shapefile, FlatGeobuf or CSV"), "{error}");
    let gpkg = dir.file("s.gpkg");
    s.run("share.exportLayer", &json!({"layer": "Section", "path": gpkg})).unwrap();
    let (back, _) = rustgis_data::io::read_path(std::path::Path::new(&gpkg)).unwrap();
    assert_eq!(back.coord_crs(), Crs::Engineering);
    assert_eq!(back.geometry_type, GeometryType::Polygon);
    // A 3D model of it is in its metres, from its corner: the square is 100 m across.
    let obj = dir.file("s.obj");
    s.run("share.export3d", &json!({"layer": "Section", "path": obj, "height": 10})).unwrap();
    let text = std::fs::read_to_string(&obj).unwrap();
    let widest = text.lines().filter_map(|l| l.strip_prefix("v ")?.split(' ').next()?.parse::<f64>().ok()).fold(0.0, f64::max);
    assert!((widest - 100.0).abs() < 1e-3, "{widest}");
    // A 3D model far past Web Mercator's ±20,037,508 m latitude band keeps its local y span unclamped.
    add(
        &mut s,
        "FarSection",
        r#"{"type":"FeatureCollection","crs":{"type":"name","properties":{"name":"ENGINEERING"}},"features":[{"type":"Feature","properties":{},"geometry":{"type":"Polygon","coordinates":[[[0,30000000],[100,30000000],[100,30000100],[0,30000100],[0,30000000]]]}}]}"#,
    );
    let far_obj = dir.file("far.obj");
    s.run("share.export3d", &json!({"layer": "FarSection", "path": far_obj, "height": 10})).unwrap();
    let far_text = std::fs::read_to_string(&far_obj).unwrap();
    let deepest =
        far_text.lines().filter_map(|l| l.strip_prefix("v ")?.split(' ').nth(2)?.parse::<f64>().ok().map(f64::abs)).fold(0.0, f64::max);
    assert!((deepest - 100.0).abs() < 1e-3, "{deepest}");
    // A CSV's x and y columns are its metres too.
    add(
        &mut s,
        "Pegs",
        r#"{"type":"FeatureCollection","crs":{"type":"name","properties":{"name":"ENGINEERING"}},"features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[12.5,5000040]}}]}"#,
    );
    let csv = dir.file("s.csv");
    s.run("share.exportLayer", &json!({"layer": "Pegs", "path": csv})).unwrap();
    let text = std::fs::read_to_string(&csv).unwrap();
    assert!(text.contains("12.5") && text.contains("5000040"), "{text}");
}

#[test]
fn engineering_review_regressions() {
    let dir = Dir::new("regressions");
    // 1. countPoints allows planar point counts on engineering layers, while refusing line/polygon summaries.
    let mut s = Session::new(Project::default());
    add(&mut s, "Section", SECTION);
    add(
        &mut s,
        "Wells",
        r#"{"type":"FeatureCollection","crs":{"type":"name","properties":{"name":"ENGINEERING"}},"features":[
            {"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[50,5000050]}},
            {"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[200,5000050]}}]}"#,
    );
    s.run("gp.run", &json!({"tool": "countPoints", "params": {"polygons": "Section", "points": "Wells", "output": "Counts"}})).unwrap();
    let counts = &s.map().layer_by_name("Counts").unwrap().dataset;
    assert_eq!(counts.coord_crs(), Crs::Engineering);
    assert_eq!(counts.value(0, counts.field_index("point_count").unwrap()), &rustgis_data::Value::Int(1));
    add(
        &mut s,
        "Faults",
        r#"{"type":"FeatureCollection","crs":{"type":"name","properties":{"name":"ENGINEERING"}},"features":[
            {"type":"Feature","properties":{},"geometry":{"type":"LineString","coordinates":[[0,5000050],[100,5000050]]}}]}"#,
    );
    let err = s
        .run("gp.run", &json!({"tool": "countPoints", "params": {"polygons": "Section", "points": "Faults", "output": "Bad"}}))
        .unwrap_err();
    assert!(err.contains("no place"), "{err}");

    // 2. Position text naming ENGINEERING is rejected on an Earth map too.
    let mut earth = Session::new(Project::default());
    let err = earth.run("map.convertPosition", &json!({"position": "1000 mE 2000 mN ENGINEERING"})).unwrap_err();
    assert!(err.contains("no place on the globe"), "{err}");
    let err = earth.run("map.goToXY", &json!({"position": "1000 mE 2000 mN ENGINEERING"})).unwrap_err();
    assert!(err.contains("no place on the globe"), "{err}");

    // 3. Multi-layer ZIP containing both an engineering drawing and a WGS84 layer separates active-map ids and onOtherMaps.
    let zip_path = dir.file("mixed.zip");
    let bytes = rustgis_data::zip::write(&[
        ("section.geojson".into(), SECTION.as_bytes().to_vec()),
        ("places.geojson".into(), PLACES.as_bytes().to_vec()),
    ])
    .unwrap();
    std::fs::write(&zip_path, bytes).unwrap();
    let mut zip_s = Session::new(Project::default());
    let res = zip_s.run("layer.addData", &json!({"path": zip_path})).unwrap();
    assert_eq!(res["layers"].as_array().unwrap().len(), 1, "{res}");
    assert_eq!(res["onOtherMaps"].as_array().unwrap().len(), 1, "{res}");
    assert!(res["onOtherMaps"][0]["map"].is_string() && res["onOtherMaps"][0]["layer"].is_u64(), "{res}");

    // 4. Plugin picks on an engineering map keep local x/y (or extent) with crs ENGINEERING and enter panel state.
    let pkg = rustgis_plugins::Package::from_zip(&rustgis_plugins::testing::pick_package("eng-crs-pick")).unwrap();
    rustgis_plugins::load(pkg, "test").unwrap();
    let st = s
        .run(
            "plugin.panel",
            &json!({"id": "eng-crs-pick", "values": {"spot": {"lon": 0.0, "lat": 0.0}, "area": {"bbox": [0.0, 0.0, 0.001, 0.001]}}}),
        )
        .unwrap();
    assert_eq!(st["values"]["spot"]["crs"], "ENGINEERING", "{st}");
    assert!(st["values"]["spot"].get("lon").is_none() && st["values"]["spot"]["x"].is_f64(), "{st}");
    assert_eq!(st["values"]["area"]["crs"], "ENGINEERING", "{st}");
    assert!(st["values"]["area"].get("bbox").is_none() && st["values"]["area"]["extent"].is_array(), "{st}");
    let echoed = s.run("plugin:eng-crs-pick/q", &json!({"panel": {"spot": {"x": 12.5, "y": 40.0, "crs": "ENGINEERING"}}})).unwrap();
    assert_eq!(echoed["panel"]["changed"], json!(["spot"]), "{echoed}");
    assert_eq!(echoed["panel"]["values"]["spot"], json!({"x": 12.5, "y": 40.0, "crs": "ENGINEERING"}), "{echoed}");
    rustgis_plugins::unload("eng-crs-pick");
}

/// Each map an add makes is framed once, on all of the add's layers there, whichever map it ends
/// on, and framing one out of view leaves the extent history of the map in view (#1971).
#[test]
fn a_map_an_add_makes_is_framed_once_on_all_its_layers() {
    use rustgis_data::io::{GpkgMode, GpkgTable};
    let dir = Dir::new("framed-once");
    // Tables come in by name: the drawing's last, or first.
    let gpkg = |drawing: &str| {
        let path = dir.file(&format!("{drawing}.gpkg"));
        for (name, x, y, crs) in
            [("b_west", -60.0, 10.0, Crs::LonLat), ("c_east", 60.0, 40.0, Crs::LonLat), (drawing, 4000.0, 9000.0, Crs::Engineering)]
        {
            let mut ds = rustgis_data::Dataset::new(name, GeometryType::Point, vec![]);
            ds.held_in = crs;
            ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(x, y))), vec![]);
            let table = GpkgTable { mode: GpkgMode::AddTable, name: Some(name.into()) };
            rustgis_data::source::gpkg::write_table_in(&ds, std::path::Path::new(&path), crs, &table).unwrap();
        }
        path
    };
    for (drawing, ends_on) in [("d_plan", 0), ("a_plan", 1)] {
        let path = gpkg(drawing);
        for stream in [true, false] {
            let mut s = Session::new(Project::default());
            add(&mut s, "Section", SECTION);
            s.run("map.zoomIn", &json!({})).unwrap();
            s.record_extent();
            let (view, back) = (s.map().camera, s.back.len());
            assert!(back > 0);
            s.run("layer.addData", &json!({"path": path, "stream": stream})).unwrap();
            let way = format!("{drawing}, stream {stream}");
            assert_eq!((s.project.maps.len(), s.project.active_map), (2, ends_on), "{way}");
            assert_eq!(s.project.maps[0].camera, view, "the drawing's map keeps its view: {way}");
            if ends_on == 0 {
                assert_eq!(s.back.len(), back, "{way}");
            } else {
                assert!(s.back.is_empty(), "one framing of the new map, none to go back to: {way}");
            }
            // Framed on both: as zooming to them again leaves it.
            let framed = s.project.maps[1].camera;
            s.project.active_map = 1;
            let ids: Vec<u32> = s.map().layers.iter().map(|l| l.id).collect();
            assert_eq!(ids.len(), 2, "{way}");
            s.zoom_to_layers(&ids, rustgis_map::ExtentOf::All);
            assert_eq!(s.map().camera, framed, "{way}");
        }
        // Begun on an empty map, the one it takes is framed as well as the one it makes.
        for stream in [true, false] {
            let mut s = Session::new(Project::default());
            s.run("layer.addData", &json!({"path": path, "stream": stream})).unwrap();
            assert_eq!(s.project.maps.len(), 2, "{drawing}, stream {stream}");
            for map in 0..2 {
                let framed = s.project.maps[map].camera;
                assert_ne!(framed, rustgis_map::Map::new("Made").camera, "map {map}: {drawing}, stream {stream}");
                s.project.active_map = map;
                let ids: Vec<u32> = s.map().layers.iter().map(|l| l.id).collect();
                s.zoom_to_layers(&ids, rustgis_map::ExtentOf::All);
                assert_eq!(s.map().camera, framed, "map {map}: {drawing}, stream {stream}");
            }
        }
    }
}

/// `"zoom": false` keeps the view of a map a GeoPackage's tables are given too, read whole or in
/// place; without it that map is framed (#1971).
#[test]
fn zoom_false_leaves_a_map_made_for_a_geopackage_as_made() {
    use base64::Engine;
    let dir = Dir::new("zoom-false");
    let path = dir.file("places.gpkg");
    let mut places = rustgis_data::Dataset::new("places", GeometryType::Point, vec![]);
    places.push(Some(Geometry::Point(rustgis_geom::Coord::new(10.0, 50.0))), vec![]);
    rustgis_data::source::gpkg::write_in(&places, std::path::Path::new(&path), Crs::LonLat).unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(std::fs::read(&path).unwrap());
    for stream in [false, true] {
        let camera = |zoom: Value| {
            let mut s = Session::new(Project::default());
            add(&mut s, "Section", SECTION);
            let p = json!({"fileName": "places.gpkg", "data": data, "stream": stream, "zoom": zoom});
            s.run("layer.addDataBytes", &p).unwrap();
            assert_eq!((s.project.maps.len(), s.project.active_map), (2, 1), "stream {stream}");
            // A new map starts where the map in view was.
            (s.project.maps[0].camera, s.map().camera)
        };
        // Its resolution is in its own projection's units, so the centre says whether it moved.
        let same = |(a, b): (rustgis_map::Camera, rustgis_map::Camera)| {
            (a.center.x - b.center.x).abs() < 1.0 && (a.center.y - b.center.y).abs() < 1.0
        };
        let (kept, framed) = (camera(json!(false)), camera(Value::Null));
        assert!(same(kept), "stream {stream}: {kept:?}");
        assert!(!same(framed), "stream {stream}: {framed:?}");
    }
}

/// An add of several layers that comes back to a map it made frames it on all of them, not only on
/// the first (#1971).
#[test]
fn an_add_that_comes_back_frames_the_map_it_makes_on_all_its_layers() {
    let point = |x: f64, crs: &str| {
        format!(
            r#"{{"type":"FeatureCollection"{crs},"features":[{{"type":"Feature","properties":{{}},"geometry":{{"type":"Point","coordinates":[{x},{x}]}}}}]}}"#
        )
    };
    let site = r#","crs":{"type":"name","properties":{"name":"ENGINEERING"}}"#;
    let mut s = Session::new(Project::default());
    add(&mut s, "Places", PLACES);
    s.registry.commands.push(crate::CommandSpec::new("test.addAll", "Add All", "Test", |s, p| {
        let maps_before = s.project.maps.len();
        for text in p["texts"].as_array().unwrap() {
            crate::cmd::layer::add_data_text(s, &json!({"fileName": "part.geojson", "text": text}))?;
        }
        crate::cmd::layer::frame_made_maps(s, maps_before, None);
        Ok(Value::Null)
    }));
    s.run("test.addAll", &json!({"texts": [point(100.0, site), point(20.0, ""), point(900.0, site)]})).unwrap();
    assert_eq!((s.project.maps.len(), s.project.active_map), (2, 1));
    let framed = s.map().camera;
    assert!((framed.center.x - 500.0).abs() < 1.0 && (framed.center.y - 500.0).abs() < 1.0, "{framed:?}");
    assert!(s.back.is_empty());
}

/// A command's record of where its layers went is of the map itself, not its place among the maps
/// or its name: one moved meanwhile is still gone back to, and a result that names a map another
/// has the name of is read as the one the layer is on (#1971).
#[test]
fn a_commands_maps_are_known_by_themselves_not_by_place_or_name() {
    fn point(name: &str, crs: Crs) -> rustgis_data::Dataset {
        let mut ds = rustgis_data::Dataset::new(name, GeometryType::Point, vec![]);
        ds.held_in = crs;
        ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), vec![]);
        ds
    }
    let mut s = Session::new(Project::default());
    add(&mut s, "Places", PLACES);
    // Two maps of one name, as a file can hold; the add begins on the second.
    s.project.maps.push(rustgis_map::Map::new(s.project.maps[0].name.clone()));
    s.project.active_map = 1;
    add(&mut s, "Start", PLACES);
    s.registry.commands.push(crate::CommandSpec::new("test.twoMembers", "Two Members", "Test", |s, _| {
        use crate::cmd::layer::{add_dataset, landed_layers};
        add_dataset(s, point("first", Crs::LonLat));
        add_dataset(s, point("plan", Crs::Engineering));
        // A second member begins and ends on the drawing's map, and goes back to the first's.
        let began = s.project.active_map;
        let back = add_dataset(s, point("back", Crs::LonLat));
        let name = s.map().name.clone();
        let marks = add_dataset(s, point("marks", Crs::Engineering));
        let result = json!({"layers": [marks], "onOtherMaps": [{"map": name, "layer": back}]});
        assert_eq!(landed_layers(s, began, &result), [(2, marks), (1, back)]);
        // The two maps with a place on the globe change places.
        s.project.maps.swap(0, 1);
        add_dataset(s, point("again", Crs::LonLat));
        Ok(Value::Null)
    }));
    s.run("test.twoMembers", &json!({})).unwrap();
    let landed: Vec<Vec<&str>> = s.project.maps.iter().map(|m| m.layers.iter().map(|l| l.name.as_str()).collect()).collect();
    assert_eq!(landed, [vec!["again", "back", "first", "Start"], vec!["Places"], vec!["marks", "plan"]]);
}

/// Every way a map stops being a drawing's puts it on what new maps are drawn on: its only layer
/// given a place on the globe, a layer with one pasted on it, and one added to it.
#[test]
fn a_map_no_longer_a_drawings_takes_the_look_of_new_maps() {
    use rustgis_map::Rgba;
    let plum = Rgba::rgb(0x66, 0x33, 0x44);
    let text =
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
    let add = |s: &mut Session| s.run("layer.addDataText", &json!({"fileName": "Sites.geojson", "text": text})).unwrap();
    for (chosen, expected) in [
        ((None, None), (Basemap::Paper, None)),
        ((Some(Basemap::Ocean), None), (Basemap::Ocean, None)),
        ((Some(Basemap::Blank), Some(plum)), (Basemap::Blank, Some(plum))),
    ] {
        for way in ["define", "paste", "add"] {
            let mut s = Session::new(Project::default());
            if way != "add" {
                add(&mut s);
            }
            match way {
                "define" => {
                    s.run("layer.defineProjection", &json!({"layer": "Sites", "crs": "ENGINEERING"})).unwrap();
                }
                "paste" => {
                    s.run("layer.copy", &json!({"layer": "Sites"})).unwrap();
                    s.run("map.new", &json!({})).unwrap();
                    s.run("map.projection", &json!({"type": "engineering"})).unwrap();
                }
                _ => {
                    s.run("map.projection", &json!({"type": "engineering"})).unwrap();
                }
            }
            assert_eq!(s.map().projection, Projection::Engineering, "{way}");
            (s.new_map_basemap, s.new_map_paper) = chosen;
            match way {
                "define" => {
                    s.run("layer.defineProjection", &json!({"layer": "Sites", "crs": "EPSG:4326"})).unwrap();
                }
                "paste" => {
                    s.run("layer.paste", &json!({})).unwrap();
                }
                _ => {
                    add(&mut s);
                }
            }
            assert_eq!(s.map().projection, Projection::WebMercator, "{way}");
            assert_eq!((s.map().basemap, s.map().paper), expected, "{way}");
        }
    }
}
