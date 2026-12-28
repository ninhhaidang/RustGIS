use rustgis_analysis::{Inputs, Output};
use rustgis_data::crs_block::CrsBlock;
use rustgis_data::loss::LossCode;
use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Shape, Value, Zm};
use serde_json::json;
use std::collections::HashMap;

#[derive(Default)]
struct Layers {
    data: HashMap<String, Dataset>,
    selected: HashMap<String, Vec<usize>>,
}
impl Inputs for Layers {
    fn dataset(&self, name: &str) -> Option<&Dataset> {
        self.data.get(name)
    }
    fn selection(&self, name: &str) -> &[usize] {
        self.selected.get(name).map(Vec::as_slice).unwrap_or(&[])
    }
}
fn output(layers: &Layers, params: serde_json::Value) -> Dataset {
    match rustgis_analysis::run("merge", layers, &params).unwrap().output {
        Output::Layer(ds) => ds,
        _ => panic!("expected a vector layer"),
    }
}
fn point(x: f64) -> Option<Geometry> {
    Some(Geometry::Point(Coord::new(x, 88.0)))
}

#[test]
fn combines_schemas_without_converting_or_overwriting_conflicting_fields() {
    let mut a = Dataset::new(
        "A",
        GeometryType::Point,
        vec![Field::new("name", FieldType::Text), Field::new("value", FieldType::Integer), Field::new("value_2", FieldType::Text)],
    );
    a.fields[0].alias = Some("Title".into());
    a.push_next(point(1.0), vec![Value::Text("a".into()), Value::Int(i64::MAX), Value::Text("keep".into())]);
    let mut b = Dataset::new(
        "B",
        GeometryType::Point,
        vec![Field::new("NAME", FieldType::Text), Field::new("value", FieldType::Double), Field::new("extra", FieldType::Boolean)],
    );
    b.push_next(
        Some(Geometry::MultiPoint(vec![Coord::new(2.0, 88.0), Coord::new(3.0, 88.0)])),
        vec![Value::Text("b".into()), Value::Float(1.5), Value::Bool(true)],
    );
    let mut c = Dataset::new("C", GeometryType::Point, vec![Field::new("value", FieldType::Double)]);
    c.push_next(None, vec![Value::Float(2.5)]);
    let layers = Layers { data: HashMap::from([("A".into(), a.clone()), ("B".into(), b.clone()), ("C".into(), c)]), ..Default::default() };
    let ds = output(&layers, json!({"inputs":["A","B","C"],"output":"Combined"}));
    assert_eq!(ds.name, "Combined");
    assert_eq!(ds.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["name", "value", "value_2", "value_3", "extra"]);
    assert_eq!(ds.fields[0].alias.as_deref(), Some("Title"));
    assert_eq!(ds.value(0, 1), &Value::Int(i64::MAX));
    assert_eq!(ds.value(0, 2), &Value::Text("keep".into()));
    assert_eq!(ds.value(1, 0), &Value::Text("b".into()));
    assert_eq!(ds.value(1, 3), &Value::Float(1.5));
    assert_eq!(ds.value(2, 3), &Value::Float(2.5));
    assert_eq!(ds.value(2, 0), &Value::Null);
    assert_eq!(ds.features.iter().map(|f| f.id).collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(ds.features[0].geometry, a.features[0].geometry);
    assert_eq!(ds.features[1].geometry, b.features[0].geometry);
    assert!(ds.features[2].geometry.is_none());
    assert_eq!(layers.data["A"], a, "inputs are unchanged");
}

#[test]
fn honors_each_selection_and_can_drop_attributes() {
    let mut layers = Layers::default();
    for name in ["A", "B"] {
        let mut ds = Dataset::new(name, GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        for i in 0..3 {
            ds.push_next(point(i as f64), vec![Value::Int(i)]);
        }
        layers.data.insert(name.into(), ds);
    }
    layers.selected.insert("A".into(), vec![2, usize::MAX]);
    layers.selected.insert("B".into(), vec![1]);
    let ds = output(&layers, json!({"inputs":" A ; B ","attributes":false}));
    assert!(ds.fields.is_empty());
    assert_eq!(ds.features.len(), 2);
    assert_eq!(ds.features[0].geometry, point(2.0));
    assert_eq!(ds.features[1].geometry, point(1.0));
    assert!(ds.features.iter().all(|f| f.attrs.is_empty()));
}

#[test]
fn preserves_line_parts_and_polygon_holes_without_projection() {
    let ring = vec![Coord::new(0.0, 87.0), Coord::new(1.0, 87.0), Coord::new(1.0, 89.0), Coord::new(0.0, 87.0)];
    for (ty, g) in [
        (GeometryType::Polyline, Geometry::Line(vec![ring.clone(), vec![]])),
        (GeometryType::Polygon, Geometry::Polygon(vec![vec![ring.clone(), ring.clone()], vec![]])),
    ] {
        let mut ds = Dataset::new("A", ty, vec![]);
        ds.push_next(Some(g.clone()), vec![]);
        let layers = Layers { data: HashMap::from([("A".into(), ds)]), ..Default::default() };
        assert_eq!(output(&layers, json!({"inputs":["A"]})).features[0].geometry, Some(g));
    }
}

#[test]
fn rejects_bad_lists_tables_and_mixed_geometry_types() {
    let mut layers = Layers {
        data: HashMap::from([
            ("A".into(), Dataset::new("A", GeometryType::Point, vec![])),
            ("B".into(), Dataset::new("B", GeometryType::Polygon, vec![])),
            ("table".into(), Dataset::new("table", GeometryType::None, vec![])),
        ]),
        ..Default::default()
    };
    for p in [
        json!({"inputs":[]}),
        json!({"inputs":["A",42]}),
        json!({"inputs":[["A"]]}),
        json!({"inputs":";"}),
        json!({"inputs":"missing"}),
        json!({"inputs":"A;B"}),
        json!({"inputs":"table"}),
        json!({"inputs":"A","attributes":"yes"}),
    ] {
        assert!(rustgis_analysis::run("merge", &layers, &p).is_err(), "{p}");
    }
    layers.data.get_mut("A").unwrap().push_next(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0)]])), vec![]);
    assert!(rustgis_analysis::run("merge", &layers, &json!({"inputs":"A"})).is_err());
}

/// Heights merged are in the vertical system the layers agree on. When they don't, or one's isn't
/// known, they are as they were and the result's system is unknown, which is said when it loses a
/// known one. A layer without heights has no say.
#[test]
fn merged_heights_are_in_the_vertical_system_the_layers_agree_on() {
    let system = |name: &str| {
        CrsBlock::vertical(
            &json!({"type": "VerticalCRS", "name": name,
                "datum": {"type": "VerticalReferenceFrame", "name": name},
                "coordinate_system": {"subtype": "vertical", "axis": [
                    {"name": "Height", "abbreviation": "H", "direction": "up", "unit": "metre"}]}})
            .to_string(),
        )
        .unwrap()
    };
    let (one, other, unknown) = (Some(system("One")), Some(system("Other")), Some(CrsBlock::unknown()));
    let merge = |a: &Option<CrsBlock>, b: &Option<CrsBlock>| {
        let layer = |name: &str, block: &Option<CrsBlock>| {
            let mut ds = Dataset::new(name, GeometryType::Point, vec![]);
            let height = Zm::new(Some(vec![5.0]), None).unwrap();
            ds.push_next_shape(Shape::with_zm(point(1.0).unwrap(), height).ok(), vec![]);
            ds.crs_block.clone_from(block);
            (name.to_string(), ds)
        };
        let layers = Layers { data: HashMap::from([layer("A", a), layer("B", b)]), ..Default::default() };
        let r = rustgis_analysis::run("merge", &layers, &json!({"inputs": ["A", "B"]})).unwrap();
        let said: Vec<_> = r.losses.iter().map(|l| l.code).collect();
        let Output::Layer(ds) = r.output else { panic!("expected a layer") };
        assert!(ds.features.rows().all(|row| row.zm().as_deref().and_then(Zm::z) == Some(&[5.0][..])));
        (ds.crs_block, said)
    };
    let lost = vec![LossCode::DroppedVerticalCrs];
    assert_eq!(merge(&one, &one), (one.clone(), vec![]));
    assert_eq!(merge(&None, &None), (None, vec![]));
    assert_eq!(merge(&unknown, &unknown), (unknown.clone(), vec![]));
    assert_eq!(merge(&None, &unknown), (unknown.clone(), vec![]));
    for (a, b) in [(&one, &other), (&one, &unknown), (&one, &None), (&None, &one)] {
        assert_eq!(merge(a, b), (unknown.clone(), lost.clone()), "{a:?} {b:?}");
    }
    // Two systems this version can't use (from a newer one) may differ: neither is taken for both.
    let newer = |name: &str| Some(serde_json::from_value::<CrsBlock>(json!({"vertical": {"type": "Newer", "name": name}})).unwrap());
    assert_eq!(merge(&newer("a"), &newer("a")), (newer("a"), vec![]));
    assert_eq!(merge(&newer("a"), &newer("b")), (unknown.clone(), lost.clone()));
    // B's one feature with heights isn't among those selected, so the result's are all A's.
    let tall = |name: &str, block: &Option<CrsBlock>, z: Option<f64>| {
        let mut ds = Dataset::new(name, GeometryType::Point, vec![]);
        let height = Zm::new(z.map(|z| vec![z]), Some(vec![1.0])).unwrap();
        ds.push_next_shape(Shape::with_zm(point(1.0).unwrap(), height).ok(), vec![]);
        ds.crs_block.clone_from(block);
        ds
    };
    let mut b = tall("B", &other, Some(9.0));
    b.push_next_shape(None, vec![]);
    let mut layers = Layers { data: HashMap::from([("A".into(), tall("A", &one, Some(5.0))), ("B".into(), b)]), ..Default::default() };
    layers.selected.insert("B".into(), vec![1]);
    // Nor has C one, whose only vertex lacks its height.
    layers.data.insert("C".into(), tall("C", &other, Some(f64::NAN)));
    let block_of = |layers: &Layers, tool: &str, p: serde_json::Value| {
        let r = rustgis_analysis::run(tool, layers, &p).unwrap();
        assert!(r.losses.iter().all(|l| l.code != LossCode::DroppedVerticalCrs), "{:?}", r.losses);
        let Output::Layer(ds) = r.output else { panic!("expected a layer") };
        assert!(ds.features.any_zm());
        ds.crs_block
    };
    assert_eq!(block_of(&layers, "merge", json!({"inputs": ["A", "B"]})), one);
    assert_eq!(block_of(&layers, "merge", json!({"inputs": ["C", "A"]})), one);
    // The same one whatever the layers' order: "One" without a code is the same as with either.
    let coded = |code: u32| {
        let mut block = serde_json::to_value(system("One")).unwrap();
        block["vertical"]["id"] = json!({"authority": "EPSG", "code": code});
        Some(serde_json::from_value::<CrsBlock>(block).unwrap())
    };
    let three =
        [("X", &one), ("Y", &coded(5703)), ("Z", &coded(5773))].map(|(name, block)| (name.to_string(), tall(name, block, Some(1.0))));
    let layers = Layers { data: HashMap::from(three), ..Default::default() };
    for order in [["X", "Y", "Z"], ["Y", "X", "Z"], ["Y", "Z", "X"]] {
        let r = rustgis_analysis::run("merge", &layers, &json!({"inputs": order})).unwrap();
        assert_eq!(r.losses.iter().map(|l| l.code).collect::<Vec<_>>(), lost, "{order:?}");
        let Output::Layer(ds) = r.output else { panic!("expected a layer") };
        assert_eq!(ds.crs_block, unknown, "{order:?}");
    }
    // With its code, whichever of the two gives it.
    for order in [["X", "Y"], ["Y", "X"]] {
        assert_eq!(block_of(&layers, "merge", json!({"inputs": order})), coded(5703), "{order:?}");
    }
    // Ellipsoidal heights agree only when both layers are on the same datum.
    let ellipsoidal = Some(CrsBlock::ellipsoidal());
    let merge_ellipsoidal = |held_a: rustgis_data::raster::Crs, held_b: rustgis_data::raster::Crs| {
        let mut a = tall("A", &ellipsoidal, Some(5.0));
        a.held_in = held_a;
        let mut b = tall("B", &ellipsoidal, Some(7.0));
        b.held_in = held_b;
        let layers = Layers { data: HashMap::from([("A".into(), a), ("B".into(), b)]), ..Default::default() };
        let r = rustgis_analysis::run("merge", &layers, &json!({"inputs": ["A", "B"]})).unwrap();
        let said: Vec<_> = r.losses.iter().map(|l| l.code).collect();
        let Output::Layer(ds) = r.output else { panic!("expected a layer") };
        (ds.crs_block, said)
    };
    use rustgis_data::raster::Crs;
    assert_eq!(merge_ellipsoidal(Crs::LonLat, Crs::Epsg(32632)), (ellipsoidal.clone(), vec![]));
    assert_eq!(merge_ellipsoidal(Crs::Epsg(25832), Crs::Epsg(25832)), (ellipsoidal.clone(), vec![]));
    assert_eq!(merge_ellipsoidal(Crs::LonLat, Crs::Epsg(25832)), (unknown.clone(), lost.clone()));
    assert_eq!(merge_ellipsoidal(Crs::Epsg(32632), Crs::Epsg(25832)), (unknown.clone(), lost.clone()));
    assert_eq!(merge_ellipsoidal(Crs::Engineering, Crs::LonLat), (unknown.clone(), lost.clone()));
    assert_eq!(merge_ellipsoidal(Crs::Engineering, Crs::Engineering), (unknown, lost));
}
