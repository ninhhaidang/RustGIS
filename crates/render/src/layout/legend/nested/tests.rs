use super::*;
use rustgis_data::{Dataset, Field, FieldType, Geometry, Value};
use rustgis_map::symbology::OTHER_FILL;
use rustgis_map::{Layer, Renderer, Symbol};

const RED: Rgba = Rgba::rgb(200, 0, 0);

/// A map of one point layer of proportional circles, `min` to `max` points across, over the
/// values 1 to 9, filled red, with the outline `edge` wide.
fn circles(min: f32, max: f32, edge: f32) -> Map {
    let mut ds = Dataset::new("Towns", GeometryType::Point, vec![Field::new("n", FieldType::Double)]);
    for n in [1.0, 9.0] {
        ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Float(n)]);
    }
    let base = Symbol { fill: RED, stroke: RED, stroke_width: edge, size: 6.0, marker: Default::default() };
    let mut map = Map::new("m");
    let id = map.add_dataset(ds);
    let l = map.layer_mut(id).unwrap();
    l.renderer = Renderer::Proportional { field: "n".into(), base, min_size: min, max_size: max, min: 1.0, max: 9.0 };
    map
}

fn options(sizes: LegendSizes) -> LegendOptions<'static> {
    static LABELS: BTreeMap<String, String> = BTreeMap::new();
    static CLASSES: std::sync::LazyLock<ClassLabels> = std::sync::LazyLock::new(Default::default);
    LegendOptions {
        hide_other: false,
        show_no_data: false,
        names: false,
        exclude: &[],
        layer_order: &[],
        labels: &LABELS,
        class_labels: &CLASSES,
        counts: None,
        scale: 1e6,
        size: 1.0,
        text_size: rustgis_map::layout::LEGEND_TEXT_PT,
        sizes,
    }
}

/// The legend of `map` in a white picture 200 points square, a pixel a point.
fn drawn(map: &Map, sizes: LegendSizes) -> Pixmap {
    drawn_at(map, sizes, 1)
}

/// [`drawn`] at `ppp` pixels a point.
fn drawn_at(map: &Map, sizes: LegendSizes, ppp: u32) -> Pixmap {
    let mut pm = Pixmap::new(200 * ppp, 200 * ppp).unwrap();
    pm.fill(tiny_skia::Color::WHITE);
    let pm_side = (200 * ppp) as f32;
    crate::canvas::with_canvas(&mut pm, |c| {
        let r = Rect::from_xywh(0.0, 0.0, pm_side, pm_side).unwrap();
        legend_missing(c, r, map, (("", ""), 1, LegendFit::Manual), None, options(sizes), INK, f64::from(ppp));
    });
    pm
}

fn is_red(pm: &Pixmap, x: u32, y: u32) -> bool {
    pm.pixel(x, y).is_some_and(|p| p.red() > 150 && p.green() < 60 && p.blue() < 60)
}

/// The first and last pixel rows with red in them.
fn red_rows(pm: &Pixmap) -> (u32, u32) {
    let rows: Vec<u32> = (0..pm.height()).filter(|&y| (0..pm.width()).any(|x| is_red(pm, x, y))).collect();
    (rows[0], *rows.last().unwrap())
}

#[test]
fn a_label_is_level_with_its_markers_top_or_a_line_under_the_one_above() {
    // Tops far enough apart: each label at its top.
    assert_eq!(places(&[60.0, 40.0, 10.0], 16.0), (68.0, vec![8.0, 28.0, 58.0], 68.0));
    // Closer than a line: pushed down, and the block grows to hold the last.
    assert_eq!(places(&[20.0, 19.0, 18.0], 16.0), (28.0, vec![8.0, 24.0, 40.0], 48.0));
    // One marker, and none sized.
    assert_eq!(places(&[20.0], 16.0), (28.0, vec![8.0], 28.0));
    assert_eq!(places(&[20.0, 0.0], 16.0), (28.0, vec![8.0, 28.0], 36.0));
}

#[test]
fn nested_sizes_make_one_row_largest_first() {
    let map = circles(10.0, 40.0, 1.0);
    let rows = legend_rows(&map, None, &options(LegendSizes::Rows));
    assert_eq!(rows.len(), 3);
    let nested = legend_rows(&map, None, &options(LegendSizes::Nested));
    let [LegendRow::Sizes(_, block)] = nested.as_slice() else { panic!("{} rows", nested.len()) };
    let labels: Vec<&str> = block.iter().map(|(e, _)| e.label.as_str()).collect();
    assert_eq!(labels, ["9", "5", "1"]);
    assert!(block[0].1.height() > block[1].1.height() && block[1].1.height() > block[2].1.height());
}

#[test]
fn markers_of_one_size_are_labelled_from_the_largest_value_down() {
    let map = circles(20.0, 20.0, 1.0);
    // The middle one's size is worked out from the ends, so all three are alike.
    let rows = legend_rows(&map, None, &options(LegendSizes::Nested));
    let [LegendRow::Sizes(_, block)] = rows.as_slice() else { panic!("{} rows", rows.len()) };
    let labels: Vec<&str> = block.iter().map(|(e, _)| e.label.as_str()).collect();
    assert_eq!(labels, ["9", "5", "1"]);
}

#[test]
fn nested_circles_stand_on_one_base() {
    let map = circles(10.0, 40.0, 1.0);
    let (rows, nested) = (drawn(&map, LegendSizes::Rows), drawn(&map, LegendSizes::Nested));
    let ((top, bottom), (rows_top, rows_bottom)) = (red_rows(&nested), red_rows(&rows));
    // As tall as the largest circle alone, where the rows stack all three.
    assert!((40..=43).contains(&(bottom - top)), "{top} {bottom}");
    assert!(rows_bottom - rows_top > 60, "{rows_top} {rows_bottom}");
    // The smallest reaches the base too: red on the axis just above it, and the outline of each
    // meets there.
    let axis: Vec<u32> = (0..200).filter(|&x| is_red(&nested, x, bottom - 2)).collect();
    assert!(!axis.is_empty());
}

#[test]
fn the_markers_ink_meets_at_the_base_and_each_leader_starts_on_it() {
    let mut map = circles(10.0, 40.0, 1.0);
    // Rings: beside the axis, each marker's top shows, and one bottom for all of them.
    let Renderer::Proportional { base, .. } = &mut map.layers[0].renderer else { panic!() };
    base.fill = Rgba::new(0, 0, 0, 0);
    let pm = drawn_at(&map, LegendSizes::Nested, 4);
    let (top, bottom) = red_rows(&pm);
    // As tall as the largest ring and its outline: 41 points.
    assert!((161..=167).contains(&(bottom - top)), "{top} {bottom}");
    let red: Vec<u32> = (0..pm.width()).filter(|&x| (0..pm.height()).any(|y| is_red(&pm, x, y))).collect();
    let x = (red[0] + red[red.len() - 1]) / 2 - 3;
    let runs = (top.saturating_sub(2)..=bottom).filter(|&y| is_red(&pm, x, y) && !is_red(&pm, x, y - 1)).count();
    assert_eq!(runs, 4);
}

#[test]
fn a_circle_without_an_edge_gets_one_in_the_legends_ink() {
    let nested = drawn_at(&circles(10.0, 40.0, 0.0), LegendSizes::Nested, 4);
    let (_, bottom) = red_rows(&nested);
    let red: Vec<u32> = (0..nested.width()).filter(|&x| (0..nested.height()).any(|y| is_red(&nested, x, y))).collect();
    let (left, axis) = (red[0], (red[0] + red[red.len() - 1]) / 2);
    // Left of the axis, where no leader runs, the two inner circles' edges cross the red.
    let y = bottom - 20;
    let first = (left..axis).find(|&x| is_red(&nested, x, y)).unwrap();
    let edges = (first..axis).filter(|&x| !is_red(&nested, x, y)).count();
    assert!(edges >= 2, "{edges}");
}

#[test]
fn classes_stay_rows_over_a_size_block() {
    let mut map = circles(10.0, 40.0, 1.0);
    let l: &mut Layer = &mut map.layers[0];
    l.renderer = Renderer::Unique {
        field: "n".into(),
        classes: vec![("1".into(), l.renderer.base_symbol()), ("9".into(), l.renderer.base_symbol())],
        other: Symbol { fill: OTHER_FILL, ..l.renderer.base_symbol() },
        ramp: rustgis_map::Ramp::Lagoon,
        class_labels: Default::default(),
        other_label: None,
        class_strokes: Default::default(),
        other_strokes: Vec::new(),
        class_fills: Default::default(),
        other_fills: Vec::new(),
        expression: None,
    };
    l.size_by = Some(rustgis_map::symbol_by::SizeBy {
        field: "n".into(),
        min: 1.0,
        max: 9.0,
        min_size: 4.0,
        max_size: 20.0,
        scaling: Default::default(),
    });
    let rows = legend_rows(&map, None, &options(LegendSizes::Nested));
    let classes = rows.iter().filter(|r| matches!(r, LegendRow::Class(..))).count();
    assert_eq!((classes, rows.len()), (3, 4));
    assert!(matches!(rows.last(), Some(LegendRow::Sizes(_, block)) if block.len() == 3));
}

#[test]
fn stacked_markers_are_measured_by_their_ink() {
    use rustgis_map::{LineMark, LineMarkers, LineStroke, Marker};
    let map = circles(10.0, 40.0, 0.0);
    let l = &map.layers[0];
    // A 20 point circle shifted 3 points down, edged by half a point as it has no outline.
    let mark = LineMarkers { mark: LineMark::Marker(Marker::Circle), size: 20.0, ..LineMarkers::default() };
    let stroke = LineStroke { color: Some(RED), width: Some(0.0), offset: 3.0, markers: Some(mark), ..LineStroke::default() };
    let mut entry = l.renderer.legend().remove(0);
    entry.strokes = vec![stroke];
    let LegendRow::Sizes(_, block) = block(l, vec![entry], 1e6) else { panic!() };
    let ink = block[0].1;
    assert!((ink.height() - 20.5).abs() < 0.1 && (ink.down - 13.25).abs() < 0.1, "{} {}", ink.height(), ink.down);
}

#[test]
fn a_size_of_zero_takes_no_ink_and_gets_no_edge() {
    let mut map = circles(10.0, 40.0, 1.0);
    let l = &mut map.layers[0];
    let base = l.renderer.base_symbol();
    l.renderer = Renderer::Unique {
        field: "n".into(),
        classes: vec![("1".into(), base)],
        other: base,
        ramp: rustgis_map::Ramp::Lagoon,
        class_labels: Default::default(),
        other_label: None,
        class_strokes: Default::default(),
        other_strokes: Vec::new(),
        class_fills: Default::default(),
        other_fills: Vec::new(),
        expression: None,
    };
    l.size_by = Some(rustgis_map::symbol_by::SizeBy {
        field: "n".into(),
        min: 1.0,
        max: 9.0,
        min_size: 0.0,
        max_size: 20.0,
        scaling: Default::default(),
    });
    let rows = legend_rows(&map, None, &options(LegendSizes::Nested));
    let Some(LegendRow::Sizes(_, block)) = rows.last() else { panic!("no block") };
    let smallest = &block[block.len() - 1];
    assert_eq!(smallest.0.label, "n 1");
    assert_eq!((smallest.1.height(), smallest.1.side), (0.0, 0.0));
}

#[test]
fn a_stacked_mark_sized_zero_takes_no_height() {
    use rustgis_map::{LineMark, LineMarkers, LineStroke, Marker};
    let map = circles(10.0, 40.0, 0.0);
    let l = &map.layers[0];
    // A stack's mark scaled to nothing, in a colour of its own and with no outline.
    let mark = LineMarkers { mark: LineMark::Marker(Marker::Circle), size: 0.0, ..LineMarkers::default() };
    let stroke = LineStroke { color: Some(RED), width: Some(0.0), markers: Some(mark), ..LineStroke::default() };
    let mut entry = l.renderer.legend().remove(0);
    (entry.symbol.size, entry.strokes) = (0.0, vec![stroke]);
    let LegendRow::Sizes(_, block) = block(l, vec![entry], 1e6) else { panic!() };
    assert_eq!((block[0].1.height(), block[0].1.side), (0.0, 0.0));
}

#[test]
fn a_stack_with_no_outline_gets_one_in_the_legends_ink_and_an_outlined_one_stays() {
    use rustgis_map::{LineMark, LineMarkers, LineStroke, Marker};
    let ink = Rgba::rgb(1, 2, 3);
    let mark = |size, outline| LineStroke {
        color: Some(RED),
        width: Some(2.0),
        markers: Some(LineMarkers { mark: LineMark::Marker(Marker::Circle), size, outline, ..LineMarkers::default() }),
        ..LineStroke::default()
    };
    let symbol = circles(10.0, 40.0, 0.0).layers[0].renderer.base_symbol();
    // Fills alone: each mark is edged, as wide as a bare marker's edge at any reference factor.
    let bare = [mark(20.0, None), mark(0.0, None)];
    let (_, edged_marks) = edged(&symbol, &bare, 2.0, ink);
    assert_eq!(edged_marks[0].markers.unwrap().outline, Some(ink));
    assert_eq!(edged_marks[0].width, Some(EDGE / 2.0));
    // One sized zero stays without ink.
    assert_eq!(edged_marks[1].markers.unwrap().outline, None);
    // A stack that outlines any of its marks is drawn as it is.
    let designed = [mark(20.0, Some(RED)), mark(10.0, None)];
    assert_eq!(edged(&symbol, &designed, 1.0, ink).1.as_ref(), &designed);
}
