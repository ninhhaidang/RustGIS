//! A legend's fit is measured on what its frame shows, as the page draws it (#4495).

use super::*;

/// A session holding three 1,500 × 1,000 m page rectangles 3 km apart (`Paginas`, in EPSG:31984)
/// and one 500 × 400 m square inside each (`Classes`), of classes A, B and C, drawn by class; and a
/// layout "L" whose one frame is a series over the pages, on its first page.
fn atlas(dir: &std::path::Path) -> Session {
    std::fs::create_dir_all(dir).unwrap();
    let sq = |x0: f64, y0: f64, w: f64, h: f64| json!({"type": "Polygon", "coordinates": [[[x0, y0], [x0 + w, y0], [x0 + w, y0 + h], [x0, y0 + h], [x0, y0]]]});
    let crs = json!({"type": "name", "properties": {"name": "urn:ogc:def:crs:EPSG::31984"}});
    let (x0, y0) = (360_000.0, 7_750_000.0);
    let feature = |key: &str, value: String, g: Value| json!({"type": "Feature", "properties": {key: value}, "geometry": g});
    let pages: Vec<Value> =
        (0..3).map(|k| feature("nome", format!("Page {}", k + 1), sq(x0 + f64::from(k) * 3000.0, y0, 1500.0, 1000.0))).collect();
    let classes: Vec<Value> = (0..3)
        .map(|k| feature("classe", ["A", "B", "C"][k as usize].into(), sq(x0 + f64::from(k) * 3000.0 + 500.0, y0 + 300.0, 500.0, 400.0)))
        .collect();
    let write = |name: &str, features: Vec<Value>| {
        let path = dir.join(name);
        std::fs::write(&path, json!({"type": "FeatureCollection", "crs": crs, "features": features}).to_string()).unwrap();
        path
    };
    let (classes, pages) = (write("classes.geojson", classes), write("paginas.geojson", pages));
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": classes, "name": "Classes"})).unwrap();
    s.run("layer.addData", &json!({"path": pages, "name": "Paginas"})).unwrap();
    s.run("layer.symbology", &json!({"layer": "Classes", "type": "unique", "field": "classe"})).unwrap();
    s.run("layout.new", &json!({"name": "L", "page": "a4", "orientation": "landscape", "template": "blank"})).unwrap();
    s.run("layout.addFrame", &json!({"layout": "L", "map": "Map", "x": 10, "y": 10, "w": 210, "h": 140})).unwrap();
    s.run("layout.series", &json!({"layout": "L", "layer": "Paginas", "nameField": "nome", "frame": 1, "margin": 0})).unwrap();
    s.run("layout.seriesPage", &json!({"layout": "L", "page": 0})).unwrap();
    s
}

/// The fit notices of adding a legend of frame 1, `h` mm tall, with or without every class and
/// feature counts.
fn fit_notices(s: &mut Session, h: f64, all_classes: bool, show_counts: bool) -> Vec<String> {
    let mark = s.notice_mark();
    let p = json!({"layout": "L", "kind": "legend", "frame": 1, "x": 225, "y": 10, "w": 60, "h": h, "title": "",
        "allClasses": all_classes, "showCounts": show_counts});
    s.run("layout.addElement", &p).unwrap();
    s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("more than fits its box")).collect()
}

/// A series page's legend lists one class and the pages: in a box that holds those rows but not
/// every class's, no notice says it doesn't fit; listing every class, one does.
#[test]
fn a_series_pages_legend_is_measured_on_its_frame() {
    let dir = std::env::temp_dir().join(format!("rustgis-legend-fit-{}", std::process::id()));
    let mut s = atlas(&dir);
    // 16 mm holds the page's rows (12 mm do), not every class's (24 mm do).
    let h = 16.0;
    for counts in [false, true] {
        assert!(fit_notices(&mut s, h, false, counts).is_empty(), "counts {counts}");
        assert_eq!(fit_notices(&mut s, h, true, counts).len(), 1, "counts {counts}");
    }
    let _ = std::fs::remove_dir_all(dir);
}
