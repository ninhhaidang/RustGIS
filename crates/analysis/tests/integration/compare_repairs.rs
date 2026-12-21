//! Compare Repairs (#2003) through the public tool dispatch: one row per invalid feature with what
//! each rule of Repair Geometry would make of it, valid features left out, the input unchanged,
//! selections, lines, the same rows on many threads as one at a time, and tables refused.
use rustgis_analysis::{Inputs, Output, ToolResult};
use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value, ValueRef};
use serde_json::json;

struct Layer {
    ds: Dataset,
    selected: Vec<usize>,
}
impl Inputs for Layer {
    fn dataset(&self, name: &str) -> Option<&Dataset> {
        (name == "input").then_some(&self.ds)
    }
    fn selection(&self, _: &str) -> &[usize] {
        &self.selected
    }
}

type Ring<'a> = &'a [(f64, f64)];

fn pts(r: Ring) -> Vec<Coord> {
    r.iter().map(|&(x, y)| Coord::new(x, y)).collect()
}
fn multi(parts: &[&[Ring]]) -> Geometry {
    Geometry::Polygon(parts.iter().map(|rings| rings.iter().map(|r| pts(r)).collect()).collect())
}
fn square(x: f64, y: f64, side: f64) -> Vec<(f64, f64)> {
    vec![(x, y), (x + side, y), (x + side, y + side), (x, y + side), (x, y)]
}
fn layer(ty: GeometryType, geometries: Vec<Option<Geometry>>) -> Layer {
    let mut ds = Dataset::new("input", ty, vec![Field::new("name", FieldType::Text)]);
    for (i, g) in geometries.into_iter().enumerate() {
        ds.push_next(g, vec![Value::Text(format!("f{i}"))]);
    }
    Layer { ds, selected: vec![] }
}
fn run(l: &Layer) -> ToolResult {
    rustgis_analysis::run("compareRepairs", l, &json!({"input": "input"})).unwrap()
}
fn table(r: &ToolResult) -> &Dataset {
    let Output::Table(ds) = &r.output else { panic!("expected a table") };
    ds
}
fn value<'a>(ds: &'a Dataset, row: usize, field: &str) -> ValueRef<'a> {
    ds.value(row, ds.field_index(field).unwrap_or_else(|| panic!("no field {field}")))
}
fn float(ds: &Dataset, row: usize, field: &str) -> Option<f64> {
    match value(ds, row, field) {
        ValueRef::Float(v) => Some(v),
        ValueRef::Null => None,
        v => panic!("{field} is {v:?}"),
    }
}
fn int(ds: &Dataset, row: usize, field: &str) -> Option<i64> {
    match value(ds, row, field) {
        ValueRef::Int(v) => Some(v),
        ValueRef::Null => None,
        v => panic!("{field} is {v:?}"),
    }
}
fn text(ds: &Dataset, row: usize, field: &str) -> String {
    match value(ds, row, field) {
        ValueRef::Text(t) => t.to_string(),
        v => panic!("{field} is {v:?}"),
    }
}
fn differ(ds: &Dataset, row: usize) -> Option<bool> {
    match value(ds, row, "differ") {
        ValueRef::Bool(b) => Some(b),
        ValueRef::Null => None,
        v => panic!("differ is {v:?}"),
    }
}
/// `got` is `want` to within a millionth of it.
fn near(got: Option<f64>, want: f64) {
    let got = got.expect("an area");
    assert!((got - want).abs() <= want.abs() * 1e-6 + 1e-6, "{got} m², not {want}");
}

/// The ground area in m² of a square `side` degrees across at the origin, as Calculate Geometry
/// Attributes measures it (near the equator, a square's area hardly changes as it moves a little).
fn ground(side: f64) -> f64 {
    let l = layer(GeometryType::Polygon, vec![Some(multi(&[&[&square(0.0, 0.0, side)]]))]);
    let r = rustgis_analysis::run("calculateGeometry", &l, &json!({"input": "input"})).unwrap();
    let Output::Update { dataset, .. } = &r.output else { panic!("an update") };
    float(dataset, 0, "area_km2").unwrap() * 1e6
}

/// Each rule's result, measured, for the shapes the rules read differently, and one both repair
/// the same way; valid features have no row, and the input is left as it was.
#[test]
fn each_invalid_feature_has_a_row_with_each_rules_result() {
    let big = square(0.0, 0.0, 0.02);
    let inner = square(0.005, 0.005, 0.01);
    let unclosed: Vec<(f64, f64)> = square(0.1, 0.0, 0.02)[..4].to_vec();
    let l = layer(
        GeometryType::Polygon,
        vec![
            // Valid: no row.
            Some(multi(&[&[&square(0.2, 0.0, 0.02)]])),
            // Two squares overlapping in a quarter of each: merged, or the overlap left out.
            Some(multi(&[&[&square(0.0, 0.0, 0.02)], &[&square(0.01, 0.01, 0.02)]])),
            // A hole listed as a part of its own: filled, or a hole.
            Some(multi(&[&[&big], &[&inner]])),
            // Fixed without moving a coordinate: the same either way.
            Some(multi(&[&[&unclosed]])),
            // Nothing to repair: a row, the same under both.
            None,
        ],
    );
    let before = l.ds.clone();
    let r = run(&l);
    assert_eq!(l.ds, before, "read-only");
    let t = table(&r);
    assert_eq!(t.name, "input_repairs_compared");
    assert_eq!(t.geometry_type, GeometryType::None);
    assert_eq!(t.features.len(), 4, "{:?}", r.messages);
    let ids: Vec<Option<i64>> = (0..4).map(|row| int(t, row, "feature")).collect();
    // Ids start at 1: the valid first feature is 1.
    assert_eq!(ids, [Some(2), Some(3), Some(4), Some(5)]);
    for (row, id) in ids.iter().enumerate() {
        assert_eq!(t.features[row].id, id.unwrap() as u64);
        assert!(t.features[row].geometry.is_none());
    }

    let quarter = ground(0.01);
    let whole = ground(0.02);
    // Overlapping squares: Even-Odd leaves the overlap out.
    assert!(text(t, 0, "smh_repairs").contains("parts_overlap"), "{}", text(t, 0, "smh_repairs"));
    assert!(text(t, 0, "eo_repairs").ends_with("even_odd"), "{}", text(t, 0, "eo_repairs"));
    near(float(t, 0, "smh_area_m2"), 2.0 * whole - quarter);
    near(float(t, 0, "eo_area_m2"), 2.0 * whole - 2.0 * quarter);
    near(float(t, 0, "eo_removed_m2"), quarter);
    near(float(t, 0, "eo_added_m2"), 0.0);
    assert_eq!((int(t, 0, "smh_parts"), int(t, 0, "smh_holes")), (Some(1), Some(0)));
    assert_eq!(int(t, 0, "eo_holes"), Some(0));
    assert_eq!(differ(t, 0), Some(true));
    // A hole listed as a part: Even-Odd keeps it a hole.
    near(float(t, 1, "smh_area_m2"), whole);
    near(float(t, 1, "eo_area_m2"), whole - ground(0.01));
    near(float(t, 1, "eo_removed_m2"), ground(0.01));
    assert_eq!((int(t, 1, "smh_parts"), int(t, 1, "smh_holes")), (Some(1), Some(0)));
    assert_eq!((int(t, 1, "eo_parts"), int(t, 1, "eo_holes")), (Some(1), Some(1)));
    assert_eq!(differ(t, 1), Some(true));
    // Closed without moving a coordinate: the same under both, no area between them.
    assert_eq!(text(t, 2, "smh_repairs"), "ring_not_closed");
    assert_eq!(text(t, 2, "eo_repairs"), "ring_not_closed");
    assert_eq!(float(t, 2, "smh_area_m2"), float(t, 2, "eo_area_m2"));
    assert_eq!((float(t, 2, "eo_added_m2"), float(t, 2, "eo_removed_m2")), (Some(0.0), Some(0.0)));
    assert_eq!(differ(t, 2), Some(false));
    // No geometry: written without one under both.
    assert_eq!((text(t, 3, "smh_repairs"), text(t, 3, "eo_repairs")), ("null_geometry".into(), "null_geometry".into()));
    assert_eq!((float(t, 3, "smh_area_m2"), int(t, 3, "smh_parts")), (Some(0.0), Some(0)));
    assert_eq!(differ(t, 3), Some(false));

    assert_eq!(
        r.messages,
        ["Compare Repairs: 4 of 5 features are invalid; Shells Minus Holes and Even-Odd would repair 2 of them differently"]
    );
    assert!(r.losses.is_empty(), "{:?}", r.losses);
}

/// A layer with nothing wrong gives an empty table and says so; a selection limits the rows.
#[test]
fn valid_layers_and_selections() {
    let l = layer(GeometryType::Polygon, vec![Some(multi(&[&[&square(0.0, 0.0, 1.0)]]))]);
    let r = run(&l);
    assert_eq!(table(&r).features.len(), 0);
    assert_eq!(r.messages, ["Compare Repairs: no invalid features in 1 feature: there is nothing to repair"]);

    let overlapping = multi(&[&[&square(0.0, 0.0, 0.02)], &[&square(0.01, 0.01, 0.02)]]);
    let mut l = layer(GeometryType::Polygon, vec![Some(overlapping.clone()), Some(overlapping)]);
    l.selected = vec![1];
    let r = run(&l);
    let t = table(&r);
    assert_eq!(t.features.len(), 1);
    assert_eq!(int(t, 0, "feature"), Some(2), "the second feature's id");
    assert_eq!(
        r.messages[0],
        "Compare Repairs: 1 of 1 feature is invalid; Shells Minus Holes and Even-Odd would repair 1 of them differently"
    );
}

/// A line is repaired the same way under both rules: it has parts but no area or holes.
#[test]
fn lines_have_no_areas() {
    let repeated = Geometry::Line(vec![pts(&[(0.0, 0.0), (0.0, 0.0), (1.0, 1.0)])]);
    let l = layer(GeometryType::Polyline, vec![Some(repeated)]);
    let r = run(&l);
    let t = table(&r);
    assert_eq!(t.features.len(), 1);
    assert_eq!(text(t, 0, "smh_repairs"), "repeated_vertex");
    assert_eq!(text(t, 0, "eo_repairs"), "repeated_vertex");
    assert_eq!((int(t, 0, "smh_parts"), int(t, 0, "smh_holes")), (Some(1), None));
    for field in ["smh_area_m2", "eo_area_m2", "eo_added_m2", "eo_removed_m2"] {
        assert_eq!(float(t, 0, field), None, "{field}");
    }
    assert_eq!(differ(t, 0), Some(false));
}

/// Enough features to be compared on several threads give the rows each gives alone, in order.
#[test]
fn many_features_give_the_rows_each_gives_alone() {
    let shapes: Vec<Option<Geometry>> = (0..600)
        .map(|i| {
            let x = f64::from(i % 30) * 0.05;
            let y = f64::from(i / 30) * 0.05;
            Some(match i % 3 {
                0 => multi(&[&[&square(x, y, 0.02)], &[&square(x + 0.01, y + 0.01, 0.02)]]),
                1 => multi(&[&[&square(x, y, 0.02)]]),
                _ => multi(&[&[&square(x, y, 0.02)], &[&square(x + 0.005, y + 0.005, 0.01)]]),
            })
        })
        .collect();
    let all = run(&layer(GeometryType::Polygon, shapes.clone()));
    let all = table(&all);
    assert_eq!(all.features.len(), 400);
    let mut row = 0;
    for (i, g) in shapes.into_iter().enumerate() {
        let alone = run(&layer(GeometryType::Polygon, vec![g]));
        let alone = table(&alone);
        if alone.features.is_empty() {
            continue;
        }
        let mut want: Vec<Value> = alone.features[0].attrs.clone();
        want[0] = Value::Int(i as i64 + 1);
        assert_eq!(all.features[row].attrs, want, "feature {i}");
        row += 1;
    }
    assert_eq!(row, 400);
}

/// A table, a missing layer and no parameters are refused.
#[test]
fn tables_and_missing_layers_are_refused() {
    let table_only = Layer { ds: Dataset::new("input", GeometryType::None, vec![]), selected: vec![] };
    let e = rustgis_analysis::run("compareRepairs", &table_only, &json!({"input": "input"})).unwrap_err();
    assert_eq!(e, "Compare Repairs needs a layer with geometry: 'input' is a table");
    assert!(rustgis_analysis::run("compareRepairs", &table_only, &json!({"input": "nope"})).is_err());
    assert!(rustgis_analysis::run("compareRepairs", &table_only, &json!({})).is_err());
}

/// A local engineering drawing has no place on the ground: its areas, and the areas between the
/// rules, are empty and said, while parts and `differ` are still given.
#[test]
fn a_drawing_without_a_place_has_no_areas() {
    let unclosed: Vec<(f64, f64)> = square(0.0, 0.0, 10.0)[..4].to_vec();
    let mut l = layer(GeometryType::Polygon, vec![Some(multi(&[&[&unclosed]]))]);
    l.ds.crs = Some(rustgis_data::raster::Crs::Engineering);
    l.ds.held_in = rustgis_data::raster::Crs::Engineering;
    let r = run(&l);
    let t = table(&r);
    assert_eq!(t.features.len(), 1);
    for field in ["smh_area_m2", "eo_area_m2", "eo_added_m2", "eo_removed_m2"] {
        assert_eq!(float(t, 0, field), None, "{field}");
    }
    assert_eq!(int(t, 0, "smh_parts"), Some(1));
    assert_eq!(differ(t, 0), Some(false));
    assert!(
        r.messages.iter().any(|m| m.starts_with("Compare Repairs: the areas of 1 feature couldn't be measured on the ground (")),
        "{:?}",
        r.messages
    );
}
