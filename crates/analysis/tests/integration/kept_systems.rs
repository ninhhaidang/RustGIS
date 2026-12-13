//! Buffer, Minimum Bounding Geometry, Feature To Point, Simplify and Dissolve keep their input's
//! coordinate system for export (#4190), and say an input read incompletely or with Z and M values
//! dropped, as the other tools that work in their input's own system do.
use rustgis_analysis::{Inputs, Output, ToolResult};
use rustgis_data::raster::Crs;
use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
use std::collections::HashMap;

struct Map(HashMap<String, Dataset>);
impl Inputs for Map {
    fn dataset(&self, layer: &str) -> Option<&Dataset> {
        self.0.get(layer)
    }
    fn selection(&self, _: &str) -> &[usize] {
        &[]
    }
}

fn square(x0: f64, y0: f64, x1: f64, y1: f64) -> Geometry {
    let c = Coord::new;
    Geometry::Polygon(vec![vec![vec![c(x0, y0), c(x1, y0), c(x1, y1), c(x0, y1), c(x0, y0)]]])
}

/// A layer of `geometries`, held in longitude/latitude and read from a file in EPSG:32616.
fn layer(name: &str, ty: GeometryType, geometries: Vec<Geometry>) -> (String, Dataset) {
    let mut ds = Dataset::new(name, ty, vec![Field::new("name", FieldType::Text)]);
    for g in geometries {
        ds.push(Some(g), vec![Value::Text("a".into())]);
    }
    ds.crs = Some(Crs::Epsg(32616));
    (name.to_string(), ds)
}

/// Fields, a road and wells in Honduras, read from files in UTM zone 16N.
fn honduras() -> Map {
    let c = Coord::new;
    Map(HashMap::from([
        layer("fields", GeometryType::Polygon, vec![square(-87.2, 14.9, -87.0, 15.1), square(-87.0, 14.9, -86.8, 15.1)]),
        layer("roads", GeometryType::Polyline, vec![Geometry::Line(vec![vec![c(-87.2, 15.0), c(-87.0, 15.05), c(-86.8, 15.0)]])]),
        layer("wells", GeometryType::Point, vec![Geometry::Point(c(-87.05, 15.0)), Geometry::Point(c(-87.15, 15.0))]),
        layer("empty", GeometryType::Polygon, vec![]),
    ]))
}

/// What each tool is run with on `input`: the tool's id and its parameters.
fn runs(input: &str) -> Vec<(&'static str, serde_json::Value)> {
    let mut runs = vec![
        ("buffer", serde_json::json!({"input": input, "distance": 1})),
        ("buffer", serde_json::json!({"input": input, "distance": 1, "dissolve": "All"})),
        ("convexHull", serde_json::json!({"input": input, "group": "All"})),
        ("convexHull", serde_json::json!({"input": input, "group": "None"})),
        ("featureToPoint", serde_json::json!({"input": input})),
        ("simplify", serde_json::json!({"input": input, "tolerance": 0.01})),
    ];
    if input == "fields" || input == "roads" || input == "empty" {
        runs.push(("dissolve", serde_json::json!({"input": input})));
    }
    runs
}

fn layer_of(r: ToolResult) -> Dataset {
    match r.output {
        Output::Layer(d) => d,
        _ => panic!("expected a layer"),
    }
}

#[test]
fn these_tools_keep_their_inputs_system_for_export() {
    let m = honduras();
    for input in ["fields", "roads", "wells", "empty"] {
        for (tool, p) in runs(input) {
            let out = layer_of(rustgis_analysis::run(tool, &m, &p).unwrap_or_else(|e| panic!("{tool} of {input}: {e}")));
            assert_eq!(out.crs, Some(Crs::Epsg(32616)), "{tool} of {input} {p}: the system an export writes");
            assert!(!out.crs_incomplete && !out.zm_dropped, "{tool} of {input}: a clean input gives a clean output");
        }
    }
}

#[test]
fn these_tools_keep_what_their_input_lost_on_reading() {
    for (incomplete, zm) in [(true, false), (false, true)] {
        let mut m = honduras();
        for ds in m.0.values_mut() {
            (ds.crs_incomplete, ds.zm_dropped) = (incomplete, zm);
        }
        for input in ["fields", "roads", "wells"] {
            for (tool, p) in runs(input) {
                let out = layer_of(rustgis_analysis::run(tool, &m, &p).unwrap_or_else(|e| panic!("{tool} of {input}: {e}")));
                assert_eq!((out.crs_incomplete, out.zm_dropped), (incomplete, zm), "{tool} of {input} {p}");
            }
        }
    }
}
