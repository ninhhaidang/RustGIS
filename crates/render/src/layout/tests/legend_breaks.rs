//! The columns a legend starts at the layers it names (#3445).

use super::*;

/// Layers `a`, `b` and `c`, top first: `a` and `c` drawn in one symbol, `b` in two classes.
fn three_layers() -> Map {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, Value};
    let mut map = Map::new("m");
    for name in ["c", "b", "a"] {
        let mut d = Dataset::new(name, GeometryType::Point, vec![Field::new("g", FieldType::Text)]);
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text("x".into())]);
        let id = map.add_dataset(d);
        if let Some(l) = map.layers.iter_mut().find(|l| l.id == id) {
            let symbol = rustgis_map::Symbol { size: 4.0, ..rustgis_map::Symbol::default_for(GeometryType::Point, 0) };
            l.renderer = rustgis_map::Renderer::Single(symbol);
            if name == "b" {
                l.renderer = rustgis_map::Renderer::Unique {
                    field: "g".into(),
                    classes: vec![("x".into(), symbol), ("y".into(), symbol)],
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

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|n| n.to_string()).collect()
}

/// The text of each column's rows when the legend asks for `columns` of them, as even as they go.
fn columns_of(map: &Map, opts: &LegendOptions, columns: usize) -> Vec<Vec<String>> {
    let rows = legend_rows(map, None, opts);
    let starts = balanced_at(&rows, columns, (1e6, 1.0)).0;
    column_parts(&rows, &starts)
        .map(|part| {
            part.iter()
                .filter_map(|r| match r {
                    LegendRow::Head(n, ..) | LegendRow::Plain(_, n, _) => Some(n.to_string()),
                    LegendRow::Class(_, e, _) => Some(e.label.clone()),
                    _ => None,
                })
                .collect()
        })
        .collect()
}

/// [`columns_of`] a legend with its names shown, its columns opened at `breaks`.
fn broken(breaks: &[&str], hide_other: bool) -> Vec<Vec<String>> {
    let breaks = names(breaks);
    let opts = LegendOptions { column_breaks: &breaks, hide_other, ..opts(true) };
    columns_of(&three_layers(), &opts, 1)
}

#[test]
fn each_layer_named_starts_a_column() {
    assert_eq!(broken(&["b"], true), [vec!["a"], vec!["b", "x", "y", "c"]]);
    assert_eq!(broken(&["C", "b"], true), [vec!["a"], vec!["b", "x", "y"], vec!["c"]]);
}

#[test]
fn the_first_layer_listed_and_one_not_listed_start_nothing() {
    let one = [vec!["a", "b", "x", "y", "c"]];
    assert_eq!(broken(&[], true), one);
    assert_eq!(broken(&["a"], true), one);
    assert_eq!(broken(&["z"], true), one);
    let (breaks, exclude) = (names(&["b"]), names(&["b"]));
    let opts = LegendOptions { column_breaks: &breaks, exclude: &exclude, ..opts(true) };
    assert_eq!(columns_of(&three_layers(), &opts, 1), [vec!["a", "c"]]);
}

#[test]
fn a_break_follows_its_layer_in_the_legends_order_and_without_names() {
    let (breaks, order) = (names(&["c"]), names(&["b", "c"]));
    let ordered = LegendOptions { column_breaks: &breaks, layer_order: &order, hide_other: true, ..opts(true) };
    assert_eq!(columns_of(&three_layers(), &ordered, 1), [vec!["b", "x", "y"], vec!["c", "a"]]);
    let breaks = names(&["b"]);
    let unnamed = LegendOptions { column_breaks: &breaks, hide_other: true, ..opts(false) };
    assert_eq!(columns_of(&three_layers(), &unnamed, 1), [vec!["a"], vec!["x", "y", "c"]]);
}

#[test]
fn the_columns_asked_for_are_not_used_with_breaks() {
    let breaks = names(&["c"]);
    let opts = LegendOptions { column_breaks: &breaks, hide_other: true, ..opts(true) };
    assert_eq!(columns_of(&three_layers(), &opts, 4), [vec!["a", "b", "x", "y"], vec!["c"]]);
}

/// Breaks that open no column still set the columns: one, whatever `columns` and the fit say.
#[test]
fn breaks_that_open_no_column_leave_one() {
    for breaks in [names(&["a"]), names(&["z"])] {
        let opts = LegendOptions { column_breaks: &breaks, hide_other: true, ..opts(true) };
        assert_eq!(columns_of(&three_layers(), &opts, 4), [vec!["a", "b", "x", "y", "c"]], "{breaks:?}");
        let map = three_layers();
        let rows = legend_rows(&map, None, &opts);
        let room = (500.0, 3.0 * LEGEND_ROW);
        for fit in [LegendFit::Manual, LegendFit::AdjustColumns, LegendFit::AdjustColumnsAndSize] {
            assert_eq!(fit_legend(&rows, (4, fit), room, (1e6, 9.0)).columns, 1, "{breaks:?} {fit:?}");
        }
    }
}

/// A name starts one column, at the first layer listed under it, so layers sharing it take no
/// more of the columns a legend has.
#[test]
fn layers_sharing_a_name_start_one_column() {
    let shared = |renamed: &str, to: &str| {
        let mut map = three_layers();
        map.layers.iter_mut().filter(|l| l.name == renamed).for_each(|l| l.name = to.into());
        let breaks = names(&[to]);
        columns_of(&map, &LegendOptions { column_breaks: &breaks, hide_other: true, ..opts(true) }, 1)
    };
    assert_eq!(shared("c", "b"), [vec!["a"], vec!["b", "x", "y", "b"]]);
    // The first of them starts the first column: the other starts none.
    assert_eq!(shared("c", "a"), [vec!["a", "b", "x", "y", "a"]]);
}

#[test]
fn no_more_columns_open_than_a_legend_takes() {
    use rustgis_data::Dataset;
    let mut map = Map::new("m");
    let all: Vec<String> = (0..9).map(|i| format!("l{i}")).collect();
    for name in &all {
        map.add_dataset(Dataset::new(name, GeometryType::Point, Vec::new()));
    }
    let opts = LegendOptions { column_breaks: &all, ..opts(true) };
    assert_eq!(columns_of(&map, &opts, 1).len(), MAX_LEGEND_COLUMNS);
}

#[test]
fn a_column_taller_than_the_room_is_said_and_a_fit_shrinks_within_the_breaks() {
    let breaks = names(&["c"]);
    let opts = LegendOptions { column_breaks: &breaks, hide_other: true, ..opts(true) };
    let map = three_layers();
    let rows = legend_rows(&map, None, &opts);
    // Three of the first column's four rows at 9 points.
    let room = (500.0, 3.0 * LEGEND_ROW);
    let manual = fit_legend(&rows, (1, LegendFit::Manual), room, (1e6, 9.0));
    assert_eq!((manual.columns, manual.too_wide, manual.too_tall), (2, false, true));
    for fit in [LegendFit::AdjustSize, LegendFit::AdjustColumns, LegendFit::AdjustColumnsAndSize] {
        let f = fit_legend(&rows, (1, fit), room, (1e6, 9.0));
        assert_eq!(f.columns, 2, "{fit:?}");
        let shrinks = fit != LegendFit::AdjustColumns;
        assert_eq!((f.too_tall, f.text_size < 9.0), (!shrinks, shrinks), "{fit:?}");
    }
}

/// The page draws the second column beside the first, from the top.
#[test]
fn a_broken_legend_draws_its_columns_side_by_side() {
    let breaks = names(&["b"]);
    let map = three_layers();
    let ink = |breaks: &[String]| {
        let mut pm = Pixmap::new(300, 300).unwrap();
        pm.fill(tiny_skia::Color::WHITE);
        let opts = LegendOptions { column_breaks: breaks, hide_other: true, ..opts(true) };
        crate::canvas::with_canvas(&mut pm, |c| {
            let r = Rect::from_xywh(0.0, 0.0, 280.0, 280.0).unwrap();
            legend_missing(c, r, &map, (("", ""), 1, LegendFit::Manual), None, opts, INK, 1.0);
        });
        let inked: Vec<(u32, u32)> = (0..300)
            .flat_map(|x| (0..300).map(move |y| (x, y)))
            .filter(|&(x, y)| pm.pixel(x, y).is_some_and(|p| p.red() < 250 || p.green() < 250 || p.blue() < 250))
            .collect();
        (inked.iter().map(|p| p.0).max().unwrap(), inked.iter().map(|p| p.1).max().unwrap())
    };
    let (one, two) = (ink(&[]), ink(&breaks));
    assert!(two.0 > one.0 && two.1 < one.1, "{one:?} {two:?}");
}
