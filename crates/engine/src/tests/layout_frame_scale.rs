//! A map frame draws at the scale it has, past the map view's coarsest zoom (#3362).

use super::*;
use rustgis_geom::Coord;
use rustgis_map::camera::MAX_RES;
use rustgis_map::layout::{ElementKind, Layout, PAPER_M_PER_PT, PT_PER_MM, frame_camera};

/// The frame called `name` on the last layout: its camera, its size in points and its scale.
fn frame(s: &Session, name: &str) -> (rustgis_map::Camera, (f64, f64), f64) {
    let l: &Layout = s.project.layouts.last().unwrap();
    let e = l.elements.iter().find(|e| e.name == name).unwrap_or_else(|| panic!("no {name}"));
    let ElementKind::MapFrame { map, center, scale, .. } = &e.kind else { panic!("{name} isn't a map frame") };
    let m = s.project.maps.iter().find(|m| &m.name == map).unwrap();
    (frame_camera(m, *center, *scale, 0.0, 0.0), (e.w * PT_PER_MM, e.h * PT_PER_MM), *scale)
}

/// The x range of the map the frame called `name` shows, in map units.
fn shown_x(s: &Session, name: &str) -> (f64, f64) {
    let (cam, (w, h), _) = frame(s, name);
    (cam.to_map(0.0, h / 2.0, w, h).x, cam.to_map(w, h / 2.0, w, h).x)
}

/// A world map in a blank layout's 40 mm frame, zoomed to all its layers.
fn small_world_frame() -> Session {
    let mut s = world();
    s.run("layout.new", &json!({"name": "Small", "template": "blank"})).unwrap();
    s.run("layout.addFrame", &json!({"x": 20, "y": 20, "w": 40, "h": 40})).unwrap();
    s.run("layout.frameZoom", &json!({"to": "full"})).unwrap();
    s
}

#[test]
fn a_small_frame_zoomed_to_full_extent_holds_it() {
    let s = small_world_frame();
    let (cam, _, _) = frame(&s, "Map Frame");
    assert!(cam.res > MAX_RES, "this frame needs a coarser scale than the view's limit: {}", cam.res);
    let e = s.map().shown_extent();
    let flat = s.map().flat();
    let (west, east) =
        (flat.forward_checked(Coord::new(e.min_x, 0.0)).unwrap().x, flat.forward_checked(Coord::new(e.max_x, 0.0)).unwrap().x);
    let (left, right) = shown_x(&s, "Map Frame");
    assert!(left <= west && right >= east, "{left} to {right} doesn't hold {west} to {east}");
}

#[test]
fn a_small_frames_scale_text_reads_its_scale() {
    let s = small_world_frame();
    let (cam, _, scale) = frame(&s, "Map Frame");
    let drawn = s.map().ground_res_at(&cam) / PAPER_M_PER_PT;
    assert!((drawn / scale - 1.0).abs() < 1e-9, "drawn at 1:{drawn:.0}, set to 1:{scale:.0}");
}

#[test]
fn a_publication_holds_a_rectangle_wider_than_the_views_limit() {
    let mut s = world();
    let p = json!({"profile": "figure-1col", "grid": "none", "crs": "EPSG:3857", "extent": [-30_000_000, -1000, 30_000_000, 1000]});
    s.run("layout.publication", &p).unwrap();
    let (left, right) = shown_x(&s, "Map Frame");
    assert!(left <= -30_000_000.0 && right >= 30_000_000.0, "{left} to {right}");
}

/// The ground the frame called `name` shows, in map units: west, east, south, north.
fn shown(s: &Session, name: &str) -> [f64; 4] {
    let (cam, (w, h), _) = frame(s, name);
    let (a, b) = (cam.to_map(0.0, 0.0, w, h), cam.to_map(w, h, w, h));
    [a.x, b.x, b.y, a.y]
}

/// The inset shows four times the frame's width, but no farther out than the map view goes: past
/// that the world is a small picture in an empty box. It always holds all the frame shows.
#[test]
fn an_inset_locator_stops_at_the_views_coarsest_zoom_and_holds_the_frame() {
    let mut s = world();
    let wide = json!({"profile": "figure-1col", "crs": "EPSG:3857", "extent": [-35_000_000, -1000, 35_000_000, 1000]});
    for (case, mut p, stops) in [
        ("a continent", json!({"profile": "a4-portrait", "extent": [-150.0, -20.0, -40.0, 60.0]}), true),
        ("a country", json!({"profile": "a4-portrait", "extent": [-10.0, 40.0, 0.0, 45.0]}), false),
        ("most of the world", json!({"profile": "a4-portrait", "extent": [-180.0, -85.0, 180.0, 85.0]}), false),
        ("a frame past the limit itself", wide, false),
    ] {
        p.as_object_mut().unwrap().insert("locator".into(), json!("inset"));
        if case == "a frame past the limit itself" {
            s.run("layout.publication", &p).unwrap();
            assert!(frame(&s, "Map Frame").0.res > MAX_RES, "{case}: {}", frame(&s, "Map Frame").0.res);
        }
        s.run("layout.publication", &p).unwrap();
        let ([w, e, so, n], [iw, ie, iso, inorth]) = (shown(&s, "Map Frame"), shown(&s, "Locator"));
        let slack = (e - w) * 1e-9;
        assert!(
            iw <= w + slack && ie >= e - slack && iso <= so + slack && inorth >= n - slack,
            "{case}: the inset shows {iw} to {ie}, {iso} to {inorth} of the frame's {w} to {e}, {so} to {n}"
        );
        if stops {
            let (inset, _, _) = frame(&s, "Locator");
            assert!((inset.res / MAX_RES - 1.0).abs() < 1e-6, "{case}: {}", inset.res);
        }
        if case == "a country" {
            let times = (ie - iw) / (e - w);
            assert!((3.8..4.2).contains(&times), "{case}: the inset shows {times:.2} times the frame");
        }
    }
}

/// Where the legend's room moves or zooms out the map frame, the inset follows it: centred on it
/// and holding all it shows.
#[test]
fn an_inset_locator_follows_a_frame_moved_for_the_legend() {
    let dir = std::env::temp_dir().join(format!("rustgis-inset-moved-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a_layer_name.geojson");
    let data = json!({"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry":
        {"type": "Polygon", "coordinates": [[[0.0, 0.0], [15.0, 0.0], [15.0, 10.0], [0.0, 10.0], [0.0, 0.0]]]}}]});
    std::fs::write(&path, data.to_string()).unwrap();
    // A legend long enough to move the map aside, then one that has it drawn at a smaller scale.
    for (layers, extent, said) in [(30, [0.0, 0.0, 15.0, 10.0], "the map is moved"), (12, [5.0, 4.0, 8.7, 6.0], "the map is drawn at 1:")] {
        let mut s = Session::new(Project::default());
        for _ in 0..layers {
            s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
        }
        let p = json!({"profile": "a4-landscape", "extent": extent, "author": "", "locator": "inset"});
        let r = s.run("layout.publication", &p).unwrap();
        assert!(r["warnings"].to_string().contains(said), "{said}: {}", r["warnings"]);
        let l = s.project.layouts.last().unwrap();
        let centre = |name: &str| match l.elements.iter().find(|e| e.name == name).map(|e| &e.kind) {
            Some(ElementKind::MapFrame { center, .. }) => *center,
            _ => panic!("{said}: no {name}"),
        };
        assert_eq!(centre("Locator"), centre("Map Frame"), "{said}");
        let ([w, e, so, n], [iw, ie, iso, inorth]) = (shown(&s, "Map Frame"), shown(&s, "Locator"));
        assert!(iw <= w && ie >= e && iso <= so && inorth >= n, "{said}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
