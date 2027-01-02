//! A legend with every entry side by side in one row (#3487).

use super::*;

/// Layers `a`, `b` and `c`, top first: `a` and `c` drawn in one symbol, `b` (named `b_name`) in
/// `classes` classes `x0`, `x1` and so on.
fn layers(b_name: &str, classes: usize) -> Map {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, Value};
    let mut map = Map::new("m");
    for name in ["c", b_name, "a"] {
        let mut d = Dataset::new(name, GeometryType::Point, vec![Field::new("g", FieldType::Text)]);
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text("x0".into())]);
        let id = map.add_dataset(d);
        if let Some(l) = map.layers.iter_mut().find(|l| l.id == id) {
            let symbol = rustgis_map::Symbol { size: 4.0, ..rustgis_map::Symbol::default_for(GeometryType::Point, 0) };
            l.renderer = rustgis_map::Renderer::Single(symbol);
            if name == b_name {
                l.renderer = rustgis_map::Renderer::Unique {
                    field: "g".into(),
                    classes: (0..classes).map(|i| (format!("x{i}"), symbol)).collect(),
                    other: symbol,
                    ramp: rustgis_map::Ramp::Ember,
                    class_labels: Default::default(),
                    other_label: None,
                    class_strokes: Default::default(),
                    other_strokes: Vec::new(),
                    class_fills: Default::default(),
                    other_fills: Vec::new(),
                    expression: None,
                    keep_order: false,
                    off: Default::default(),
                    other_off: false,
                    heading: None,
                };
            }
        }
    }
    map
}

/// A legend in one row, with its names shown or not, `<all other values>` left out.
fn row(names: bool) -> LegendOptions<'static> {
    LegendOptions { one_row: true, hide_other: true, ..opts(names) }
}

/// Of each column: the text of its entry rows (those with a swatch), and how far under the top of
/// the rows the first of them starts, in points.
fn entries(rows: &[LegendRow]) -> Vec<(Vec<String>, f32)> {
    let starts = balanced_at(rows, 1, (1e6, 1.0)).0;
    column_parts(rows, &starts)
        .map(|part| {
            let (mut texts, mut top, mut y) = (Vec::new(), None, 0.0);
            for r in part {
                if let LegendRow::Plain(_, n, _) = r {
                    top.get_or_insert(y);
                    texts.push(n.to_string());
                }
                if let LegendRow::Class(_, e, _) = r {
                    top.get_or_insert(y);
                    texts.push(e.label.clone());
                }
                y += r.height(1e6, 1.0);
            }
            (texts, top.unwrap_or(f32::NAN))
        })
        .collect()
}

fn texts(columns: &[(Vec<String>, f32)]) -> Vec<Vec<String>> {
    columns.iter().map(|c| c.0.clone()).collect()
}

#[test]
fn every_entry_has_a_column_of_its_own_past_the_most_a_legend_takes() {
    let map = layers("b", 8);
    let rows = legend_rows(&map, None, &row(false));
    let columns = entries(&rows);
    let all: Vec<Vec<String>> =
        std::iter::once("a".to_string()).chain((0..8).map(|i| format!("x{i}"))).chain(["c".to_string()]).map(|t| vec![t]).collect();
    assert_eq!(texts(&columns), all);
    assert!(columns.len() > MAX_LEGEND_COLUMNS);
    assert!(columns.iter().all(|c| c.1 == 0.0), "{columns:?}");
}

#[test]
fn with_names_every_entry_is_on_the_line_under_them() {
    let map = layers("b", 3);
    let rows = legend_rows(&map, None, &row(true));
    let columns = entries(&rows);
    assert_eq!(texts(&columns), [vec!["a"], vec!["x0"], vec!["x1"], vec!["x2"], vec!["c"]]);
    assert!(columns.iter().all(|c| c.1 == LEGEND_ROW), "{columns:?}");
}

#[test]
fn a_name_wider_than_its_classes_pushes_the_next_entry_and_no_class_of_its_own() {
    let name = "a layer name far wider than its two classes side by side";
    let map = layers(name, 2);
    let rows = legend_rows(&map, None, &row(true));
    measured(&rows, (1e6, 1.0), |m| {
        let starts = balanced(m, 1, f32::INFINITY).0;
        let widths = column_widths(m, &starts);
        assert_eq!(widths.len(), 4);
        let at = rows.iter().position(|r| matches!(r, LegendRow::Class(_, e, _) if e.label == "x0")).unwrap();
        let first_class = widest_at(&rows[at..=at], (1e6, 1.0));
        let named = rows.iter().find(|r| matches!(r, LegendRow::Head(n, ..) if n == name)).unwrap().text_width(1.0, Look::default());
        // The first class's column is as wide as the class, not the name over it.
        assert_eq!(widths[1], first_class);
        // The next layer's starts past the name.
        let group = widths[1] + LEGEND_COLUMN_GAP + widths[2];
        assert!((group - named).abs() < 0.01, "{widths:?} {named}");
        assert!((across(m, &starts) - (widths.iter().sum::<f32>() + 3.0 * LEGEND_COLUMN_GAP)).abs() < 0.01);
    });
}

#[test]
fn a_row_of_one_entry_or_none_is_one_column_or_nothing() {
    let map = layers("b", 1);
    let exclude = ["a".to_string(), "c".to_string()];
    let one = LegendOptions { exclude: &exclude, ..row(false) };
    assert_eq!(texts(&entries(&legend_rows(&map, None, &one))), [vec!["x0"]]);
    let exclude = ["a".to_string(), "b".to_string(), "c".to_string()];
    let none = LegendOptions { exclude: &exclude, ..row(true) };
    let rows = legend_rows(&map, None, &none);
    assert!(rows.is_empty());
    assert!(fit_legend(&rows, (1, LegendFit::Manual), (0.0, 0.0), (1e6, 9.0)).fits());
}

#[test]
fn a_row_wider_than_its_room_is_said_and_adjust_size_shrinks_it() {
    let map = layers("b", 8);
    let rows = legend_rows(&map, None, &row(false));
    let wide = measure_at(&rows, 1, (1e6, 1.0)).0;
    let manual = fit_legend(&rows, (1, LegendFit::Manual), (wide - 5.0, 100.0), (1e6, 9.0));
    assert_eq!((manual.columns, manual.too_wide, manual.too_tall), (10, true, false));
    let fitted = fit_legend(&rows, (1, LegendFit::AdjustSize), (wide - 5.0, 100.0), (1e6, 9.0));
    assert!(fitted.fits() && fitted.text_size < 9.0, "{fitted:?}");
    assert_eq!(fitted.columns, 10);
}

/// Each entry's row is as tall as the tallest, so a larger point symbol leaves the labels beside
/// the others on one line.
#[test]
fn entries_with_symbols_of_different_sizes_stay_on_one_line() {
    let mut map = layers("b", 2);
    for l in &mut map.layers {
        if let rustgis_map::Renderer::Unique { classes, .. } = &mut l.renderer
            && let Some(class) = classes.get_mut(0)
        {
            class.1.size = 30.0;
        }
    }
    let rows = legend_rows(&map, None, &row(true));
    measured(&rows, (1e6, 1.0), |m| {
        let heights: Vec<f32> =
            rows.iter().zip(m.heights).filter(|(r, _)| matches!(r, LegendRow::Plain(..) | LegendRow::Class(..))).map(|(_, &h)| h).collect();
        assert_eq!(heights.len(), 4);
        assert!(heights[0] > LEGEND_ROW && heights.iter().all(|h| h.to_bits() == heights[0].to_bits()), "{heights:?}");
    });
}

/// The kinds of `rows`, as [`row_kinds`] names them, and each one's height in points.
fn kinds_and_heights(rows: &[LegendRow]) -> (Vec<String>, Vec<f32>) {
    (row_kinds(rows), measured(rows, (1e6, 1.0), |m| m.heights.to_vec()))
}

/// A web layer's legend picture stays in its name's column, at its own height.
#[test]
fn a_legend_picture_stays_under_its_name_and_keeps_its_height() {
    let map = layers("b", 1);
    let picture = std::sync::Arc::new(rustgis_tiles::cache::Payload::Image(Pixmap::new(40, 60).unwrap()));
    let rows = in_one_row(vec![
        LegendRow::Head("web".into(), None),
        LegendRow::Picture(picture, "web"),
        LegendRow::Plain(&map.layers[0], "c".into(), None),
    ]);
    let (kinds, heights) = kinds_and_heights(&rows);
    assert_eq!(kinds, ["Break", "Head", "Picture", "Break", "Head", "Plain(c)"]);
    assert_eq!((heights[2], heights[5]), (60.0, LEGEND_ROW));
}

/// A block of nested sizes goes on under its layer's name, or on the line under the names, and
/// neither takes the other entries' height nor gives them its own.
#[test]
fn a_block_of_nested_sizes_goes_under_the_names_and_keeps_its_height() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, Value};
    let mut map = layers("b", 1);
    let mut d = Dataset::new("towns", GeometryType::Point, vec![Field::new("n", FieldType::Double)]);
    for n in [1.0, 9.0] {
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Float(n)]);
    }
    let id = map.add_dataset(d);
    let base = rustgis_map::Symbol { size: 6.0, ..rustgis_map::Symbol::default_for(GeometryType::Point, 0) };
    map.layer_mut(id).unwrap().renderer = rustgis_map::Renderer::Proportional {
        field: "n".into(),
        base,
        min_size: 10.0,
        max_size: 60.0,
        min: 1.0,
        max: 9.0,
        legend_values: Vec::new(),
    };
    let nested = LegendOptions { sizes: rustgis_map::layout::LegendSizes::Nested, ..opts(false) };
    let block = || legend_rows(&map, None, &nested).into_iter().find(|r| matches!(r, LegendRow::Sizes(..))).unwrap();
    let class = || legend_rows(&map, None, &opts(false)).into_iter().find(|r| matches!(r, LegendRow::Class(..))).unwrap();
    // After a class of its layer, and first under the name.
    for (rows, wanted) in [
        (vec![LegendRow::Head("towns".into(), None), class(), block()], vec!["Break", "Head", "Class", "Break", "Under", "Sizes"]),
        (vec![LegendRow::Head("towns".into(), None), block(), class()], vec!["Break", "Head", "Sizes", "Break", "Under", "Class"]),
    ] {
        let (kinds, heights) = kinds_and_heights(&in_one_row(rows));
        assert_eq!(kinds, wanted);
        let at = |kind: &str| heights[kinds.iter().position(|k| k == kind).unwrap()];
        assert!(at("Sizes") > at("Class"), "{heights:?}");
        assert!(at("Class") < 60.0, "{heights:?}");
    }
}
