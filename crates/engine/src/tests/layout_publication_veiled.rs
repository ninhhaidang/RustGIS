//! A publication's legend that keeps its columns on a veiled map (#3094). Its layers are named, not
//! left to their file's name: that one holds the process and thread ids, so the legend's labels, and
//! whether the map was veiled, changed with how many threads earlier tests had started (#4322).

use super::*;
use rustgis_map::layout::{Element, ElementKind};

fn find<'a>(s: &'a Session, name: &str) -> Option<&'a Element> {
    s.project.layouts[0].elements.iter().find(|e| e.name == name)
}

/// The columns, title and layers left out of the layout's legend.
fn legend(s: &Session) -> (usize, String, Vec<String>) {
    match &find(s, "Legend").unwrap().kind {
        ElementKind::Legend { columns, title, exclude, .. } => (*columns, title.clone(), exclude.clone()),
        k => panic!("{k:?}"),
    }
}

/// A path for a file of this test run.
fn temp(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("rustgis-3095-{}-{:?}-{name}", std::process::id(), std::thread::current().id()))
}

#[test]
fn a_publication_legend_keeps_its_columns_on_a_veiled_map() {
    let mut s = Session::new(Project::default());
    let fill = [-30.0, 35.0, 70.0, 82.0];
    let [w, so, e, n] = fill;
    let ring = json!([[[w, so], [e, so], [e, n], [w, n], [w, so]]]);
    let fc = json!({"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Polygon", "coordinates": ring}}]});
    let path = temp("fill.geojson");
    std::fs::write(&path, fc.to_string()).unwrap();
    // Thirty layers make a legend too long for the room the map leaves, so the map is veiled. Named
    // as long as their file's name came to on the runs this test was made on: the file's own name
    // holds the process and thread ids, whose digits changed the labels' width.
    for _ in 0..30 {
        s.run("layer.addData", &json!({"path": path.display().to_string(), "name": "rustgis-3095-12345-ThreadId(2)-fill"})).unwrap();
    }
    let features: Vec<Value> = (0..)
        .map(|i| so + 0.25 * f64::from(i))
        .take_while(|lat| *lat <= 61.0)
        .map(|lat| json!({"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [20.0, lat]}}))
        .collect();
    let points = temp("points.geojson");
    std::fs::write(&points, json!({"type": "FeatureCollection", "features": features}).to_string()).unwrap();
    s.run("layer.addData", &json!({"path": points.display().to_string(), "stream": true, "name": "Column"})).unwrap();
    let r = s.run(
        "layout.publication",
        &json!({"profile": "a4-portrait", "extent": [10.0, 57.0, 30.0, 61.0], "author": "", "locator": "none", "legend": {"columns": 2}}),
    );
    for file in [path, points] {
        let _ = std::fs::remove_file(file);
    }
    let r = r.unwrap();
    assert_eq!(r["veiled"], json!(true), "{r}");
    assert_eq!((legend(&s).0, r["legendColumns"].as_u64()), (2, Some(2)), "{r}");
}
