//! A layer wholly transparent exports as a hidden one does, byte for byte, in PNG, PDF and SVG.

use crate::common::credit_fixture::Dir;
use crate::common::new_session;
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
use rustgis_engine::{Project, Session};
use serde_json::json;

/// A session whose map holds a raster "Relief" under a polygon layer "Square" (unlabelled), and a
/// layout "Sheet" of one map frame over both: the raster's id and the polygons'.
fn sheet() -> (Session, u32, u32) {
    let mut s = new_session(Project::default());
    let map = s.map_mut();
    map.basemap = rustgis_map::Basemap::Blank;
    map.graticule = false;
    let n = 32usize;
    let heights: Vec<f32> = (0..n * n).map(|i| ((i % n) * (i / n)) as f32).collect();
    let gt = GeoTransform { origin_x: -1.0, origin_y: 1.0, pixel_width: 2.0 / n as f64, pixel_height: -2.0 / n as f64 };
    let dem = Raster::new("Relief", n as u32, n as u32, vec![heights], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let raster = map.add_raster("Relief", rustgis_map::RasterLayer::from_path(dem, "relief.tif"));
    let mut d = Dataset::new("Square", GeometryType::Polygon, vec![]);
    let ring = vec![Coord::new(-0.5, -0.5), Coord::new(0.5, -0.5), Coord::new(0.5, 0.5), Coord::new(-0.5, 0.5), Coord::new(-0.5, -0.5)];
    d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
    let square = map.add_dataset(d);
    map.camera = rustgis_map::camera::Camera::new(rustgis_geom::lonlat_to_merc(Coord::new(0.0, 0.0)), 1200.0);
    s.run("layout.new", &json!({"name": "Sheet", "template": "map", "width": 80, "height": 80})).unwrap();
    s.project.layouts.last_mut().unwrap().elements.retain(|e| e.name == "Map Frame");
    (s, raster, square)
}

fn exported(s: &mut Session, dir: &Dir, ext: &str) -> Vec<u8> {
    let path = dir.0.join(format!("sheet.{ext}"));
    s.run("layout.export", &json!({"layout": "Sheet", "path": path, "dpi": 96})).unwrap();
    std::fs::read(path).unwrap()
}

#[test]
fn a_layer_wholly_transparent_exports_as_a_hidden_one() {
    let dir = Dir::new("transparent-export");
    for (what, raster_layer) in [("raster", true), ("polygons", false)] {
        for grouped in [false, true] {
            let (mut s, raster, square) = sheet();
            let id = if raster_layer { raster } else { square };
            for ext in ["png", "pdf", "svg"] {
                let case = format!("{what}, grouped {grouped}, {ext}");
                s.map_mut().groups.clear();
                s.map_mut().layer_mut(id).unwrap().transparency = 0.0;
                s.map_mut().layer_mut(id).unwrap().visible = false;
                let hidden = exported(&mut s, &dir, ext);
                s.map_mut().layer_mut(id).unwrap().visible = true;
                let shown = exported(&mut s, &dir, ext);
                assert!(shown != hidden, "{case}: the layer shows");
                if grouped {
                    let mut g = rustgis_map::LayerGroup::new("Faded");
                    g.children = vec![id];
                    g.transparency = 100.0;
                    s.map_mut().groups.push(g);
                } else {
                    s.map_mut().layer_mut(id).unwrap().transparency = 100.0;
                }
                assert!(exported(&mut s, &dir, ext) == hidden, "{case}: transparent, as hidden");
            }
        }
    }
}
