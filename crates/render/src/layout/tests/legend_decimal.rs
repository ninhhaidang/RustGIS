//! A layout with a decimal comma writes its legend's numbers with it (#3388).

use super::*;
use rustgis_data::{Dataset, Field, FieldType, Geometry, Value};
use rustgis_map::Renderer;
use rustgis_map::layout::LegendSizes;
use rustgis_map::symbol_by::{SizeBy, SizeScaling};

/// A map "m" of one point layer "Towns" with the values `values` in its field `field`, set by `edit`.
fn towns(field: &str, values: [f64; 2], edit: impl FnOnce(&mut rustgis_map::Layer)) -> Map {
    let mut d = Dataset::new("Towns", GeometryType::Point, vec![Field::new(field, FieldType::Double)]);
    for v in values {
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Float(v)]);
    }
    let mut map = Map::new("m");
    map.add_dataset(d);
    edit(&mut map.layers[0]);
    map
}

/// The lines the legend of `map`, set by `edit`, draws on a page with a decimal comma when `comma`.
fn lines(map: &Map, comma: bool, edit: impl FnOnce(&mut ElementKind)) -> Vec<String> {
    let mut layout = Layout::new("L", 100.0, 100.0);
    layout.decimal_comma = comma;
    let frame = serde_json::json!({"MapFrame": {"map": "m", "center": {"x": 0, "y": 0}, "scale": 1000000}});
    let frame = layout.add("Map", (60.0, 0.0, 40.0, 40.0), serde_json::from_value(frame).unwrap());
    let legend = serde_json::json!({"Legend": {"frame": frame, "title": "", "all_classes": true}});
    let mut legend: ElementKind = serde_json::from_value(legend).unwrap();
    edit(&mut legend);
    layout.add("Legend", (0.0, 0.0, 60.0, 100.0), legend);
    LINES_DRAWN.set(Some(Vec::new()));
    render(&layout, &mut [map.clone()], 96.0, &PageInfo::default()).unwrap();
    LINES_DRAWN.take().unwrap_or_default().into_iter().map(|l| l.0).collect()
}

#[test]
fn a_decimal_comma_writes_a_legends_proportional_values_with_it() {
    let map = towns("n", [225_000.0, 18_800_000.0], |l| {
        let base = l.renderer.base_symbol();
        l.renderer = Renderer::Proportional {
            field: "n".into(),
            base,
            min_size: 4.0,
            max_size: 28.0,
            min: 225_000.0,
            max: 18_800_000.0,
            legend_values: Vec::new(),
        };
    });
    assert_eq!(lines(&map, false, |_| {}), ["Towns", "225K", "9.5M", "18.8M"]);
    assert_eq!(lines(&map, true, |_| {}), ["Towns", "225K", "9,5M", "18,8M"]);
    let nested = |kind: &mut ElementKind| {
        let ElementKind::Legend { sizes, .. } = kind else { panic!("{kind:?}") };
        *sizes = LegendSizes::Nested;
    };
    assert_eq!(lines(&map, true, nested), ["Towns", "18,8M", "9,5M", "225K"]);
}

/// Only the numbers RustGIS writes take the comma: a text someone gave and a field's name keep their
/// points, and the legend's own text for a class is found by the label the layer gives it.
#[test]
fn a_decimal_comma_leaves_a_legends_own_texts_and_field_names() {
    let map = towns("pop.max", [0.5, 2.5], |l| {
        let base = l.renderer.base_symbol();
        let mut r =
            Renderer::graduated(&l.dataset, &[], "pop.max", 2, rustgis_map::ClassMethod::EqualInterval, rustgis_map::Ramp::Ember, base)
                .unwrap();
        let Renderer::Graduated { class_labels, .. } = &mut r else { panic!("{r:?}") };
        class_labels.insert(0, "v. 1.5".into());
        l.renderer = r;
        l.size_by = Some(SizeBy {
            field: "pop.max".into(),
            min: 0.5,
            max: 2.5,
            min_size: 4.0,
            max_size: 20.0,
            scaling: SizeScaling::Area,
            legend_values: Vec::new(),
        });
    });
    let expected = ["Towns", "v. 1.5", "1,50 – 2,50", "pop.max 0,50", "pop.max 1,50", "pop.max 2,50"];
    assert_eq!(lines(&map, true, |_| {}), expected);
    let own = |kind: &mut ElementKind| {
        let ElementKind::Legend { class_labels, .. } = kind else { panic!("{kind:?}") };
        class_labels.by_layer.insert("Towns".into(), [("1.50 – 2.50".to_string(), "c. 2.0".to_string())].into());
    };
    assert_eq!(lines(&map, true, own), ["Towns", "v. 1.5", "c. 2.0", "pop.max 0,50", "pop.max 1,50", "pop.max 2,50"]);
}
