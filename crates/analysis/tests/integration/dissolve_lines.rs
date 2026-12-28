//! Integration tests for dissolving line layers (#4259): Main St / Oak Ave UTM 18N road network,
//! partial collinear overlaps, touching segments, `unsplit`, summary statistics + caveat notice,
//! clean vs lossy notices, mixed geometries, and point refusal.
use rustgis_analysis::{Inputs, Output, ToolResult};
use rustgis_data::io::read_geojson;
use rustgis_data::loss::LossCode;
use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
use serde_json::json;
use std::collections::HashMap;

struct Layers(HashMap<String, Dataset>);
impl Inputs for Layers {
    fn dataset(&self, name: &str) -> Option<&Dataset> {
        self.0.get(name)
    }
    fn selection(&self, _: &str) -> &[usize] {
        &[]
    }
}

fn layer(r: ToolResult) -> Dataset {
    match r.output {
        Output::Layer(d) | Output::Update { dataset: d, .. } => d,
        _ => panic!("expected layer output"),
    }
}

fn part_count(g: Option<&Geometry>) -> usize {
    match g {
        Some(Geometry::Line(parts)) => parts.len(),
        _ => 0,
    }
}

/// The synthetic UTM 18N road layer from issue #4259:
/// - Main St: three 400 m segments, plus an exact copy of the middle one (1.2 km on the ground).
/// - Oak Ave: three 400 m segments that branch, plus a reversed copy of the first one (1.2 km).
fn issue_roads() -> Dataset {
    let geojson = r#"{
        "type": "FeatureCollection",
        "crs": {"type": "name", "properties": {"name": "urn:ogc:def:crs:EPSG::32618"}},
        "features": [
            {"type": "Feature", "properties": {"name": "Main St", "lanes": 2, "seg_m": 400.0}, "geometry": {"type": "LineString", "coordinates": [[680000, 4650000], [680400, 4650000]]}},
            {"type": "Feature", "properties": {"name": "Main St", "lanes": 2, "seg_m": 400.0}, "geometry": {"type": "LineString", "coordinates": [[680400, 4650000], [680800, 4650000]]}},
            {"type": "Feature", "properties": {"name": "Main St", "lanes": 2, "seg_m": 400.0}, "geometry": {"type": "LineString", "coordinates": [[680800, 4650000], [681200, 4650000]]}},
            {"type": "Feature", "properties": {"name": "Main St", "lanes": 2, "seg_m": 400.0}, "geometry": {"type": "LineString", "coordinates": [[680400, 4650000], [680800, 4650000]]}},
            {"type": "Feature", "properties": {"name": "Oak Ave", "lanes": 1, "seg_m": 400.0}, "geometry": {"type": "LineString", "coordinates": [[680400, 4650000], [680400, 4650400]]}},
            {"type": "Feature", "properties": {"name": "Oak Ave", "lanes": 1, "seg_m": 400.0}, "geometry": {"type": "LineString", "coordinates": [[680400, 4650400], [680400, 4650800]]}},
            {"type": "Feature", "properties": {"name": "Oak Ave", "lanes": 1, "seg_m": 400.0}, "geometry": {"type": "LineString", "coordinates": [[680400, 4650400], [680800, 4650400]]}},
            {"type": "Feature", "properties": {"name": "Oak Ave", "lanes": 1, "seg_m": 400.0}, "geometry": {"type": "LineString", "coordinates": [[680400, 4650400], [680400, 4650000]]}}
        ]
    }"#;
    let (ds, _) = read_geojson(geojson, "roads").unwrap();
    assert_eq!(ds.geometry_type, GeometryType::Polyline);
    assert_eq!(ds.features.len(), 8);
    ds
}

#[test]
fn dissolve_lines_issue_roads_by_name_and_unsplit() {
    let layers = Layers(HashMap::from([("roads".to_string(), issue_roads())]));

    // Default (unsplit = false): 2 features, 1.2 km each, 3 parts each, 0.800 km dropped notice.
    let res = rustgis_analysis::run("dissolve", &layers, &json!({"input": "roads", "field": "name"})).unwrap();
    assert!(res.losses.is_empty(), "{:?}", res.losses);
    assert!(
        res.messages.iter().any(|m| m.contains("0.800 km") && m.contains("repeated")),
        "expected dropped repeated length notice, got {:?}",
        res.messages
    );
    let out = layer(res);
    assert_eq!(out.geometry_type, GeometryType::Polyline);
    assert_eq!(out.features.len(), 2);
    let f_name = out.field_index("name").unwrap();
    let f_count = out.field_index("count").unwrap();
    let f_len = out.field_index("length_km").unwrap();
    assert_eq!(out.value(0, f_name), &Value::Text("Main St".into()));
    assert_eq!(out.value(1, f_name), &Value::Text("Oak Ave".into()));
    assert_eq!(out.value(0, f_count), &Value::Int(4));
    assert_eq!(out.value(1, f_count), &Value::Int(4));
    let main_km = out.value(0, f_len).as_f64().unwrap();
    let oak_km = out.value(1, f_len).as_f64().unwrap();
    assert!((main_km - 1.2).abs() < 1e-3, "Main St expected ~1.2 km, got {main_km}");
    assert!((oak_km - 1.2).abs() < 1e-3, "Oak Ave expected ~1.2 km, got {oak_km}");
    assert_eq!(part_count(out.features.geometry(0).as_deref()), 3);
    assert_eq!(part_count(out.features.geometry(1).as_deref()), 3);

    // Matches Calculate Geometry Attributes bit-for-bit on the dissolved layer.
    let calc_layers = Layers(HashMap::from([("out".to_string(), out.clone())]));
    let measured = layer(rustgis_analysis::run("calculateGeometry", &calc_layers, &json!({"input": "out"})).unwrap());
    let calc_len = measured.field_index("length_km").unwrap();
    assert!((measured.value(0, calc_len).as_f64().unwrap() - main_km).abs() < 1e-12);
    assert!((measured.value(1, calc_len).as_f64().unwrap() - oak_km).abs() < 1e-12);

    // With unsplit = true: Main St joins into 1 line (1.2 km); Oak Ave stays 3 parts (branch).
    let res_unsplit = rustgis_analysis::run("dissolve", &layers, &json!({"input": "roads", "field": "name", "unsplit": true})).unwrap();
    let out_unsplit = layer(res_unsplit);
    assert_eq!(out_unsplit.features.len(), 2);
    assert_eq!(part_count(out_unsplit.features.geometry(0).as_deref()), 1, "Main St joins into 1 line");
    assert_eq!(part_count(out_unsplit.features.geometry(1).as_deref()), 3, "Oak Ave keeps 3 parts at its branch");
    let main_u_km = out_unsplit.value(0, f_len).as_f64().unwrap();
    let oak_u_km = out_unsplit.value(1, f_len).as_f64().unwrap();
    assert!((main_u_km - 1.2).abs() < 1e-3, "Main St unsplit got {main_u_km}");
    assert!((oak_u_km - 1.2).abs() < 1e-3, "Oak Ave unsplit got {oak_u_km}");
}

#[test]
fn dissolve_lines_issue_roads_without_field() {
    let layers = Layers(HashMap::from([("roads".to_string(), issue_roads())]));

    // Without field: 1 feature, count 8, ~2.4 km (6 unique 400 m segments), 6 parts.
    let res = rustgis_analysis::run("dissolve", &layers, &json!({"input": "roads"})).unwrap();
    assert!(res.messages.iter().any(|m| m.contains("0.800 km") && m.contains("repeated")), "{:?}", res.messages);
    let out = layer(res);
    assert_eq!(out.features.len(), 1);
    assert_eq!(out.value(0, out.field_index("count").unwrap()), &Value::Int(8));
    let total_km = out.value(0, out.field_index("length_km").unwrap()).as_f64().unwrap();
    assert!((total_km - 2.4).abs() < 2e-3, "expected ~2.4 km, got {total_km}");
    assert_eq!(part_count(out.features.geometry(0).as_deref()), 6);

    // With unsplit = true: Main St seg 2+3 join at degree-2 (680800, 4650000); two degree-3 nodes
    // stay split -> 5 parts, still ~2.4 km.
    let out_u = layer(rustgis_analysis::run("dissolve", &layers, &json!({"input": "roads", "unsplit": true})).unwrap());
    assert_eq!(out_u.features.len(), 1);
    assert_eq!(part_count(out_u.features.geometry(0).as_deref()), 5);
    let total_u_km = out_u.value(0, out_u.field_index("length_km").unwrap()).as_f64().unwrap();
    assert!((total_u_km - 2.4).abs() < 2e-3, "expected ~2.4 km, got {total_u_km}");
}

#[test]
fn dissolve_lines_partial_overlap_and_touching_segments() {
    // 1° along the equator on WGS 84 ≈ 111.31949 km.
    let deg_km = rustgis_geom::wgs84_distance_m(Coord::new(0.0, 0.0), Coord::new(1.0, 0.0)) / 1000.0;

    // Group A: partial horizontal overlap [0, 1] and [0.4, 1.4] -> union [0, 1.4] (1.4°), 0.6° dropped.
    // Group B: reversed partial overlap [0, 1] and [1.4, 0.4] -> union [0, 1.4] (1.4°), 0.6° dropped.
    // Group C: slanted partial overlap (0,0)-(1,1) and (0.5,0.5)-(1.5,1.5) -> union 1.5x diag, 0.5x dropped.
    let c = Coord::new;
    let mut ds = Dataset::new("lines", GeometryType::Polyline, vec![Field::new("g", FieldType::Text)]);
    ds.push(Some(Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 0.0)]])), vec![Value::Text("A".into())]);
    ds.push(Some(Geometry::Line(vec![vec![c(0.4, 0.0), c(1.4, 0.0)]])), vec![Value::Text("A".into())]);
    ds.push(Some(Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 0.0)]])), vec![Value::Text("B".into())]);
    ds.push(Some(Geometry::Line(vec![vec![c(1.4, 0.0), c(0.4, 0.0)]])), vec![Value::Text("B".into())]);
    ds.push(Some(Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 1.0)]])), vec![Value::Text("C".into())]);
    ds.push(Some(Geometry::Line(vec![vec![c(0.5, 0.5), c(1.5, 1.5)]])), vec![Value::Text("C".into())]);

    let layers = Layers(HashMap::from([("lines".to_string(), ds)]));
    let res = rustgis_analysis::run("dissolve", &layers, &json!({"input": "lines", "field": "g", "unsplit": true})).unwrap();
    assert!(res.messages.iter().any(|m| m.contains("dropped") && m.contains("repeated")), "{:?}", res.messages);
    let out = layer(res);
    let f_len = out.field_index("length_km").unwrap();
    assert_eq!(out.features.len(), 3);
    assert!((out.value(0, f_len).as_f64().unwrap() - 1.4 * deg_km).abs() < 1e-3);
    assert!((out.value(1, f_len).as_f64().unwrap() - 1.4 * deg_km).abs() < 1e-3);
    let diag_expected =
        (rustgis_geom::wgs84_distance_m(c(0.0, 0.0), c(1.0, 1.0)) + rustgis_geom::wgs84_distance_m(c(1.0, 1.0), c(1.5, 1.5))) / 1000.0;
    assert!((out.value(2, f_len).as_f64().unwrap() - diag_expected).abs() < 1e-3);
    // All three groups unsplit cleanly into a single part each.
    assert_eq!(part_count(out.features.geometry(0).as_deref()), 1);
    assert_eq!(part_count(out.features.geometry(1).as_deref()), 1);
    assert_eq!(part_count(out.features.geometry(2).as_deref()), 1);

    // Touching-but-not-overlapping segments: both kept, NO dropped-length notice.
    let mut clean = Dataset::new("clean", GeometryType::Polyline, vec![Field::new("g", FieldType::Text)]);
    clean.push(Some(Geometry::Line(vec![vec![c(0.0, 0.0), c(0.5, 0.0)]])), vec![Value::Text("T".into())]);
    clean.push(Some(Geometry::Line(vec![vec![c(0.5, 0.0), c(1.0, 0.0)]])), vec![Value::Text("T".into())]);
    let clean_layers = Layers(HashMap::from([("clean".to_string(), clean)]));
    let res_clean = rustgis_analysis::run("dissolve", &clean_layers, &json!({"input": "clean", "field": "g"})).unwrap();
    assert_eq!(res_clean.messages, vec!["Dissolve: 1 features"]);
    assert!(res_clean.losses.is_empty());
    let out_clean = layer(res_clean);
    let len_clean = out_clean.value(0, out_clean.field_index("length_km").unwrap()).as_f64().unwrap();
    assert!((len_clean - deg_km).abs() < 1e-3);
    assert_eq!(part_count(out_clean.features.geometry(0).as_deref()), 2);

    // Same clean input with unsplit = true joins the touching pair into 1 line, still no dropped notice.
    let res_clean_u = rustgis_analysis::run("dissolve", &clean_layers, &json!({"input": "clean", "field": "g", "unsplit": true})).unwrap();
    assert_eq!(res_clean_u.messages, vec!["Dissolve: 1 features"]);
    assert_eq!(part_count(layer(res_clean_u).features.geometry(0).as_deref()), 1);
}

#[test]
fn dissolve_lines_statistics_and_caveat_notice() {
    let layers = Layers(HashMap::from([("roads".to_string(), issue_roads())]));
    let params = json!({
        "input": "roads",
        "field": "name",
        "statistics": [
            {"field": "seg_m", "statistic": "SUM"},
            {"field": "lanes", "statistic": "FIRST"}
        ]
    });
    let res = rustgis_analysis::run("dissolve", &layers, &params).unwrap();
    assert!(
        res.messages.iter().any(|m| m.contains("SUM") && m.contains("repeated segments")),
        "expected statistics caveat notice, got {:?}",
        res.messages
    );
    assert!(
        res.messages.iter().any(|m| m.contains("0.800 km") && m.contains("repeated")),
        "expected dropped repeated length notice, got {:?}",
        res.messages
    );
    let out = layer(res);
    let f_count = out.field_index("count").unwrap();
    let f_len = out.field_index("length_km").unwrap();
    let f_sum = out.field_index("SUM_seg_m").unwrap();
    let f_first = out.field_index("FIRST_lanes").unwrap();
    // SUM runs over all 4 merged records (including the copy -> 1600 m), while length_km is ~1.2 km.
    assert_eq!(out.value(0, f_count), &Value::Int(4));
    assert_eq!(out.value(0, f_sum), &Value::Float(1600.0));
    assert_eq!(out.value(0, f_first), &Value::Float(2.0));
    assert!((out.value(0, f_len).as_f64().unwrap() - 1.2).abs() < 1e-3);
    assert_eq!(out.value(1, f_count), &Value::Int(4));
    assert_eq!(out.value(1, f_sum), &Value::Float(1600.0));
    assert_eq!(out.value(1, f_first), &Value::Float(1.0));
    assert!((out.value(1, f_len).as_f64().unwrap() - 1.2).abs() < 1e-3);

    // Clean input with statistics: caveat notice present, NO dropped-length notice.
    let c = Coord::new;
    let mut clean = Dataset::new("clean", GeometryType::Polyline, vec![Field::new("v", FieldType::Integer)]);
    clean.push(Some(Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 0.0)]])), vec![Value::Int(10)]);
    let clean_layers = Layers(HashMap::from([("clean".to_string(), clean)]));
    let res_clean =
        rustgis_analysis::run("dissolve", &clean_layers, &json!({"input": "clean", "statistics": [{"field": "v", "statistic": "SUM"}]}))
            .unwrap();
    assert!(res_clean.messages.iter().any(|m| m.contains("SUM") && m.contains("repeated segments")));
    assert!(!res_clean.messages.iter().any(|m| m.contains("dropped")));
}

#[test]
fn dissolve_lines_mixed_geometries_point_refusal_and_polygon_unsplit_notice() {
    let c = Coord::new;

    // Point layers and tables are still refused.
    let mut pts = Dataset::new("pts", GeometryType::Point, vec![]);
    pts.push(Some(Geometry::Point(c(0.0, 0.0))), vec![]);
    let tbl = Dataset::new("tbl", GeometryType::None, vec![]);
    let m = Layers(HashMap::from([("pts".into(), pts), ("tbl".into(), tbl)]));
    for name in ["pts", "tbl"] {
        let err = rustgis_analysis::run("dissolve", &m, &json!({"input": name})).unwrap_err();
        assert!(err.contains("polygon or line layer"), "{name}: {err}");
    }

    // Line layer with non-line / empty / non-finite features leaves them out with DroppedFeature.
    let mut mixed = Dataset::new("mixed", GeometryType::Polyline, vec![Field::new("k", FieldType::Integer)]);
    mixed.push(Some(Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 0.0)]])), vec![Value::Int(1)]);
    mixed.push(Some(Geometry::Point(c(2.0, 2.0))), vec![Value::Int(1)]);
    mixed.push(Some(Geometry::Line(vec![])), vec![Value::Int(1)]);
    mixed.push(Some(Geometry::Line(vec![vec![c(f64::NAN, 0.0), c(1.0, 0.0)]])), vec![Value::Int(1)]);
    mixed.push(None, vec![Value::Int(1)]);
    // Group 2 has only a zero-length line -> written without geometry, DroppedGeometry.
    mixed.push(Some(Geometry::Line(vec![vec![c(5.0, 5.0), c(5.0, 5.0)]])), vec![Value::Int(2)]);
    let ml = Layers(HashMap::from([("mixed".into(), mixed)]));
    let res = rustgis_analysis::run("dissolve", &ml, &json!({"input": "mixed", "field": "k"})).unwrap();
    assert!(res.losses.iter().any(|l| l.code == LossCode::DroppedFeature && l.text.contains("4 feature(s)")), "{:?}", res.losses);
    assert!(res.losses.iter().any(|l| l.code == LossCode::DroppedGeometry && l.text.contains("1 feature(s)")), "{:?}", res.losses);
    let out = layer(res);
    assert_eq!(out.features.len(), 2);
    assert_eq!(out.value(0, out.field_index("count").unwrap()), &Value::Int(1));
    assert!(out.features.geometry(1).is_none());
    assert_eq!(out.value(1, out.field_index("length_km").unwrap()), &Value::Float(0.0));

    // Polygon Dissolve with unsplit = true ignores unsplit with a plain notice (no loss); default
    // omits it cleanly.
    let sq = Geometry::Polygon(vec![vec![vec![c(0.0, 0.0), c(1.0, 0.0), c(1.0, 1.0), c(0.0, 1.0), c(0.0, 0.0)]]]);
    let mut polys = Dataset::new("polys", GeometryType::Polygon, vec![]);
    polys.push(Some(sq), vec![]);
    let pl = Layers(HashMap::from([("polys".into(), polys)]));
    let plain = rustgis_analysis::run("dissolve", &pl, &json!({"input": "polys"})).unwrap();
    assert_eq!(plain.messages, vec!["Dissolve: 1 features"]);
    let with_unsplit = rustgis_analysis::run("dissolve", &pl, &json!({"input": "polys", "unsplit": true})).unwrap();
    assert!(with_unsplit.losses.is_empty());
    assert!(with_unsplit.messages.iter().any(|m| m.contains("'unsplit'") && m.contains("ignored")), "{:?}", with_unsplit.messages);
}
