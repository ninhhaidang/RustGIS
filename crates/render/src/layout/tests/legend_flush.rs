//! A legend with its layer names hidden draws its classes flush left, in line with the layers
//! drawn in one symbol (#3749).

use super::*;

/// A one-symbol polygon layer "Via", under a Unique Values line layer of the classes "Via 1" and
/// "Via 2" (top first: the last layer added is drawn on top).
fn road_classes_over_a_polygon() -> Map {
    use rustgis_data::{Dataset, Geometry};
    let (a, b, c) = (Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(1.0, 1.0));
    let mut map = Map::new("m");
    let mut park = Dataset::new("Via", GeometryType::Polygon, vec![]);
    park.push(Some(Geometry::Polygon(vec![vec![vec![a, b, c, a]]])), vec![]);
    map.add_dataset(park);
    add_roads(&mut map);
    map
}

/// A Unique Values line layer "r" of the classes "Via 1" and "Via 2" on top of `map`.
fn add_roads(map: &mut Map) {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, Value};
    let (a, c) = (Coord::new(0.0, 0.0), Coord::new(1.0, 1.0));
    let mut roads = Dataset::new("r", GeometryType::Polyline, vec![Field::new("kind", FieldType::Text)]);
    for kind in ["Via 1", "Via 2"] {
        roads.push(Some(Geometry::Line(vec![vec![a, c]])), vec![Value::Text(kind.into())]);
    }
    let id = map.add_dataset(roads);
    if let Some(l) = map.layers.iter_mut().find(|l| l.id == id) {
        let line = rustgis_map::Symbol::default_for(GeometryType::Polyline, 0);
        l.renderer = rustgis_map::Renderer::Unique {
            field: "kind".into(),
            classes: ["Via 1", "Via 2"].into_iter().map(|k| (k.to_string(), line)).collect(),
            other: line,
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

/// A row's height and a patch's width, in points: a pixel a point, they are the pixels.
const ROW: u32 = LEGEND_ROW as u32;
const SWATCH: u32 = LEGEND_SWATCH as u32;

/// A legend's options with its names shown or not, `<all other values>` left out.
fn flush(names: bool) -> LegendOptions<'static> {
    LegendOptions { hide_other: true, ..opts(names) }
}

/// The legend of `map` in one column on a white 200-point picture, a pixel a point.
fn drawn(map: &Map, opts: LegendOptions<'static>) -> Pixmap {
    let mut pm = Pixmap::new(200, 200).unwrap();
    pm.fill(tiny_skia::Color::WHITE);
    crate::canvas::with_canvas(&mut pm, |c| legend(c, Rect::from_xywh(0.0, 0.0, 200.0, 200.0).unwrap(), map, ("", 1), None, opts, 1.0));
    pm
}

/// The first pixel column with ink in `xs`, within the pixel rows `ys`.
fn first_ink(pm: &Pixmap, xs: std::ops::Range<u32>, ys: std::ops::Range<u32>) -> Option<u32> {
    xs.into_iter().find(|&x| ys.clone().any(|y| pm.pixel(x, y).is_some_and(|p| p.red() < 200 || p.green() < 200 || p.blue() < 200)))
}

/// Where the swatch and the label of the legend's first class row and of its third row, the
/// one-symbol layer's, start: a swatch within a patch's width of the edge (and a little more, for
/// a line's cap), a label after it.
fn starts(pm: &Pixmap) -> ((Option<u32>, Option<u32>), (Option<u32>, Option<u32>)) {
    let row = |top: u32| (first_ink(pm, 0..SWATCH + 2, top..top + ROW), first_ink(pm, SWATCH + 2..200, top..top + ROW));
    (row(0), row(2 * ROW))
}

#[test]
fn a_class_row_is_flush_with_a_one_symbol_row_when_names_are_hidden() {
    let map = road_classes_over_a_polygon();
    let rows = legend_rows(&map, None, &flush(false));
    assert_eq!(row_kinds(&rows), ["Class", "Class", "Plain(Via)"]);
    let ((class_swatch, class_label), (plain_swatch, plain_label)) = starts(&drawn(&map, flush(false)));
    let near = |a: Option<u32>, b: Option<u32>| matches!((a, b), (Some(a), Some(b)) if a.abs_diff(b) <= 1);
    assert!(near(class_swatch, plain_swatch), "swatches start at {class_swatch:?} and {plain_swatch:?}");
    assert!(near(class_label, plain_label), "labels start at {class_label:?} and {plain_label:?}");
}

#[test]
fn a_legend_with_names_keeps_its_class_indents() {
    let map = road_classes_over_a_polygon();
    // The name of the line layer is the first row; its classes are the next two.
    let rows = legend_rows(&map, None, &flush(true));
    assert_eq!(row_kinds(&rows), ["Head", "Class", "Class", "Plain(Via)"]);
    assert!(!flush(true).look().flush && flush(false).look().flush);
    let pm = drawn(&map, flush(true));
    let (indent, label) = (LEGEND_INDENT as u32, LEGEND_LABEL_INDENT as u32);
    let swatch = first_ink(&pm, 0..SWATCH + 2, ROW..2 * ROW);
    assert!(swatch.is_some_and(|x| x.abs_diff(indent) <= 1), "the class swatch starts at {swatch:?}");
    // Right of the swatch, which starts in and is a patch's width across.
    let text = first_ink(&pm, indent + SWATCH..200, ROW..2 * ROW);
    assert!(text.is_some_and(|x| x + 1 >= label + SWATCH), "the class label starts at {text:?}");
}

/// A class row takes one indent less room with the names hidden. Only its class rows are measured
/// here, so they decide the width: a legend's own width also follows its other rows, and can
/// shrink by more (a long name no longer shown) or not at all (a wider row that isn't a class).
#[test]
fn hidden_names_take_a_class_row_one_indent_less_room() {
    let map = road_classes_over_a_polygon();
    let rows = legend_rows(&map, None, &flush(false));
    let sides = symbol_sides(&rows, 1e6);
    let widest_of = |size: f32, flush: bool| {
        let sizes = RowSizes::of(&rows[..2], &sides[..2], size, Look { flush, ..Look::default() });
        widest(Measured::new(&rows[..2], &sides[..2], &sizes))
    };
    for size in [1.0, 2.0] {
        let (indented, flush) = (widest_of(size, false), widest_of(size, true));
        assert!((indented - flush - LEGEND_INDENT * size).abs() < 1e-3, "{indented} and {flush} at {size}");
    }
}

/// The fit and the commands that size a legend measure it as it is drawn (`LegendAsked::look`).
/// The class rows decide this legend's width (its layer's name is short), so it is one indent
/// narrower with the names hidden.
#[test]
fn the_size_a_legend_is_asked_for_follows_its_names() {
    let mut map = Map::new("m");
    add_roads(&mut map);
    let width = |layer_names: bool| {
        let asked = LegendAsked {
            all_classes: true,
            hide_other: true,
            show_no_data: false,
            layer_names,
            text_size: rustgis_map::layout::LEGEND_TEXT_PT,
            exclude: &[],
            layer_order: &[],
            column_breaks: &[],
            one_row: false,
            labels: &NO_LABELS,
            class_labels: &NO_CLASS_LABELS,
            hidden_classes: &rustgis_map::layout::HiddenClasses::NONE,
            headings: &[],
            class_details: None,
            patches: &rustgis_map::layout::LegendPatches::NONE,
            show_counts: false,
            sizes: Default::default(),
            patch: (16.0, 9.0),
            scaling: Default::default(),
            font: Default::default(),
            styles: Default::default(),
            wrap: None,
            ground: None,
        };
        legend_sizes_asked_mm(&mut map.clone(), 1e6, &asked).map(|sizes| sizes[0].0)
    };
    let indent = f64::from(LEGEND_INDENT) * 25.4 / 96.0;
    let (shown, hidden) = (width(true).unwrap_or(0.0), width(false).unwrap_or(0.0));
    assert!((shown - hidden - indent).abs() < 1e-6, "{shown} and {hidden} mm");
}
