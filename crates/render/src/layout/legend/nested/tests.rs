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
    static HIDDEN: rustgis_map::layout::HiddenClasses = rustgis_map::layout::HiddenClasses::NONE;
    LegendOptions {
        hide_other: false,
        show_no_data: false,
        names: false,
        exclude: &[],
        layer_order: &[],
        column_breaks: &[],
        one_row: false,
        labels: &LABELS,
        class_labels: &CLASSES,
        hidden_classes: &HIDDEN,
        counts: None,
        scale: 1e6,
        size: 1.0,
        text_size: rustgis_map::layout::LEGEND_TEXT_PT,
        sizes,
        patch: Default::default(),
        face: Default::default(),
        styles: Default::default(),
        halo: Default::default(),
        wrap: None,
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
        keep_order: false,
        off: Default::default(),
        other_off: false,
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
        keep_order: false,
        off: Default::default(),
        other_off: false,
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

/// A stroke of one red marker of `shape`, `size` points across, with the outline `outline` 1 point
/// wide.
fn stacked(shape: rustgis_map::LineMark, size: f32, outline: Option<Rgba>) -> rustgis_map::LineStroke {
    let mark = rustgis_map::LineMarkers { mark: shape, size, outline, ..Default::default() };
    rustgis_map::LineStroke { color: Some(RED), width: Some(1.0), markers: Some(mark), ..Default::default() }
}

/// A "+" of two hash marks, 10 points long and `width` wide.
fn plus(width: f32) -> Vec<rustgis_map::LineStroke> {
    [0.0, 90.0]
        .map(|angle| {
            let mut stroke = stacked(rustgis_map::LineMark::Hash, 10.0, None);
            stroke.width = Some(width);
            if let Some(m) = &mut stroke.markers {
                m.angle = angle;
            }
            stroke
        })
        .to_vec()
}

#[test]
fn every_mark_stands_on_the_base_and_its_leader_meets_its_top() {
    use rustgis_map::{Glyph, LineMark, Marker};
    let mut map = circles(10.0, 40.0, 0.0);
    let mut shifted = stacked(LineMark::Marker(Marker::Circle), 20.0, Some(RED));
    shifted.offset = 3.0;
    let cases = [
        ("circle", vec![stacked(LineMark::Marker(Marker::Circle), 20.0, Some(RED))]),
        ("triangle", vec![stacked(LineMark::Marker(Marker::Triangle), 20.0, Some(RED))]),
        ("character", vec![stacked(LineMark::Marker(Marker::Char(Glyph::new('A', ""))), 20.0, Some(RED))]),
        ("offset", vec![shifted]),
        ("hash plus", plus(2.0)),
    ];
    // The leaders and labels in no colour: all that shows is the marker.
    let none = Rgba::new(0, 0, 0, 0);
    for (name, strokes) in cases {
        for reference in [None, Some(2e6)] {
            map.layers[0].reference_scale = reference;
            let l = &map.layers[0];
            let mut entry = l.renderer.legend().remove(0);
            entry.strokes = strokes.clone();
            let LegendRow::Sizes(_, block) = block(l, vec![entry], 1e6) else { panic!() };
            let (base, _, _) = places(&heights(&block), LINE);
            let height = block[0].1.height();
            for opacity in [1.0, 0.5] {
                let mut pm = Pixmap::new(800, 800).unwrap();
                pm.fill(tiny_skia::Color::WHITE);
                crate::canvas::with_canvas(&mut pm, |c| {
                    draw(
                        c,
                        (0.0, 0.0, 400.0, 0.0),
                        (l, &block),
                        (opacity, 1e6),
                        (1.0, (super::super::Pass::Ink, Default::default(), 4.0)),
                        (500.0, none, none, Default::default(), Default::default()),
                    );
                });
                let rows: Vec<u32> = (0..800).filter(|&y| (0..800).any(|x| pm.pixel(x, y).unwrap().green() < 235)).collect();
                let (top, bottom) = (rows[0] as f32, rows[rows.len() - 1] as f32 + 1.0);
                let want = ((base - height) * 4.0, base * 4.0);
                assert!(
                    (top - want.0).abs() <= 2.0 && (bottom - want.1).abs() <= 2.0,
                    "{name}, k {reference:?}, opacity {opacity}: {top} {bottom}, want {want:?}"
                );
            }
        }
    }
}

#[test]
fn a_hash_marks_ink_is_as_long_as_it_is_drawn() {
    let map = circles(10.0, 40.0, 0.0);
    let l = &map.layers[0];
    // Wide, and a hairline.
    for width in [2.0, 0.0] {
        let mut entry = l.renderer.legend().remove(0);
        entry.strokes = plus(width);
        let LegendRow::Sizes(_, block) = block(l, vec![entry], 1e6) else { panic!() };
        let height = block[0].1.height();
        assert!((height - 10.0).abs() < 0.1, "width {width}: {height}");
    }
}

#[test]
fn a_see_through_block_is_composited_as_one() {
    let mut map = circles(10.0, 40.0, 1.0);
    map.layers[0].transparency = 50.0;
    let pm = drawn_at(&map, LegendSizes::Nested, 4);
    let reddish = |x, y| pm.pixel(x, y).is_some_and(|p| p.red() > p.green().saturating_add(40));
    let rows: Vec<u32> = (0..pm.height()).filter(|&y| (0..pm.width()).any(|x| reddish(x, y))).collect();
    let cols: Vec<u32> = (0..pm.width()).filter(|&x| (0..pm.height()).any(|y| reddish(x, y))).collect();
    let (bottom, axis) = (rows[rows.len() - 1], (cols[0] + cols[cols.len() - 1]) / 2);
    // Left of the axis, where no leader runs: a point in all three circles, 5 points above the base,
    // and one in the largest alone, 30 points above it.
    let (all, one) = (pm.pixel(axis - 8, bottom - 20).unwrap(), pm.pixel(axis - 12, bottom - 120).unwrap());
    assert_eq!(all, one);
}

#[test]
fn a_mark_that_shows_and_has_no_outline_gets_one_in_the_legends_ink() {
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
    // Beside an outlined mark too, which stays as it is.
    let mixed = [mark(20.0, None), mark(6.0, Some(INK))];
    let (_, edged_marks) = edged(&symbol, &mixed, 1.0, ink);
    assert_eq!(edged_marks[0].markers.unwrap().outline, Some(ink));
    assert_eq!(edged_marks[1], mixed[1]);
    // An outline no width draws is none.
    let mut hairless = mark(20.0, Some(RED));
    hairless.width = Some(0.0);
    assert_eq!(edged(&symbol, &[hairless], 1.0, ink).1[0].markers.unwrap().outline, Some(ink));
}

#[test]
fn a_mark_that_does_not_show_gets_no_edge() {
    use rustgis_map::{LineMark, Marker};
    let map = circles(10.0, 40.0, 0.0);
    let l = &map.layers[0];
    let circle = LineMark::Marker(Marker::Circle);
    // A see-through spacer under a red dot: the block is as tall as the dot and its edge.
    let mut spacer = stacked(circle, 30.0, None);
    spacer.color = Some(Rgba::new(0, 0, 0, 0));
    let mut dot = stacked(circle, 10.0, None);
    dot.width = Some(0.0);
    let mut entry = l.renderer.legend().remove(0);
    entry.strokes = vec![spacer, dot];
    assert_eq!(edged(&entry.symbol, &entry.strokes, 1.0, INK).1[0], spacer);
    let LegendRow::Sizes(_, stack) = block(l, vec![entry], 1e6) else { panic!() };
    assert!((stack[0].1.height() - 10.5).abs() < 0.1, "{}", stack[0].1.height());
    // A plain marker with no fill and no outline: no ink.
    let mut entry = l.renderer.legend().remove(0);
    entry.symbol.fill = Rgba::new(0, 0, 0, 0);
    assert_eq!(edged(&entry.symbol, &[], 1.0, INK).0, entry.symbol);
    let LegendRow::Sizes(_, plain) = block(l, vec![entry], 1e6) else { panic!() };
    assert_eq!(plain[0].1.height(), 0.0);
}

#[test]
fn a_nested_blocks_labels_are_drawn_in_the_legends_face() {
    if !crate::fonts::serif_available() {
        return;
    }
    let map = circles(8.0, 40.0, 0.0);
    let draw = |face: crate::text::Face| {
        let mut pm = Pixmap::new(200, 200).unwrap();
        pm.fill(tiny_skia::Color::WHITE);
        crate::canvas::with_canvas(&mut pm, |c| {
            let r = Rect::from_xywh(0.0, 0.0, 200.0, 200.0).unwrap();
            let opts = LegendOptions { face, ..options(LegendSizes::Nested) };
            legend_missing(c, r, &map, (("", ""), 1, LegendFit::Manual), None, opts, INK, 1.0);
        });
        pm
    };
    let serif = draw(crate::text::Face { serif: true, ..Default::default() });
    assert!(draw(Default::default()).data() != serif.data());
}

#[test]
fn a_nested_blocks_labels_take_the_label_levels_weight_and_colour() {
    use rustgis_map::layout::{LegendLevel, LegendStyles};
    let map = circles(8.0, 40.0, 0.0);
    let draw = |label: LegendLevel| {
        let mut pm = Pixmap::new(200, 200).unwrap();
        pm.fill(tiny_skia::Color::WHITE);
        crate::canvas::with_canvas(&mut pm, |c| {
            let r = Rect::from_xywh(0.0, 0.0, 200.0, 200.0).unwrap();
            let opts = LegendOptions { styles: LegendStyles { label, ..Default::default() }, ..options(LegendSizes::Nested) };
            legend_missing(c, r, &map, (("", ""), 1, LegendFit::Manual), None, opts, INK, 1.0);
        });
        pm
    };
    let plain = draw(Default::default());
    assert!(draw(LegendLevel { bold: Some(true), ..Default::default() }).data() != plain.data(), "bold");
    let blue = draw(LegendLevel { color: Some(Rgba::rgb(0, 0, 220)), ..Default::default() });
    let blues = |pm: &Pixmap| pm.pixels().iter().any(|p| p.blue() > 150 && p.red() < 90 && p.green() < 90);
    assert!(blues(&blue) && !blues(&plain), "colour");
}

#[test]
fn a_nested_blocks_larger_labels_take_taller_lines() {
    use rustgis_map::layout::{LegendLevel, LegendStyles};
    let map = circles(8.0, 40.0, 0.0);
    let rows = legend_rows(&map, None, &options(LegendSizes::Nested));
    let block = rows.iter().find_map(|row| if let LegendRow::Sizes(_, block) = row { Some(block) } else { None }).unwrap();
    let sides = symbol_sides(&rows, 1e6);
    for (size, line) in [(1.5, LINE * 1.5), (0.5, LINE)] {
        let label = LegendLevel { size: Some(size), ..Default::default() };
        let look = Look { styles: LegendStyles { label, ..Default::default() }, ..Look::default() };
        let sizes = RowSizes::of(&rows, &sides, 1.0, look);
        let m = Measured::new(&rows, &sides, &sizes);
        assert!(m.heights.contains(&places(&heights(block), line).2), "{size}: {:?}", m.heights);
    }
}

/// A block's labels take the legend's halo (#3722); its markers and leaders none.
#[test]
fn a_nested_blocks_labels_take_the_halo_and_its_markers_none() {
    use rustgis_map::layout::TextHalo;
    let map = circles(8.0, 40.0, 0.0);
    let draw = |halo: TextHalo| {
        let mut pm = Pixmap::new(200, 200).unwrap();
        pm.fill(tiny_skia::Color::WHITE);
        crate::canvas::with_canvas(&mut pm, |c| {
            let r = Rect::from_xywh(0.0, 0.0, 200.0, 200.0).unwrap();
            let opts = LegendOptions { halo, ..options(LegendSizes::Nested) };
            legend_missing(c, r, &map, (("", ""), 1, LegendFit::Manual), None, opts, INK, 1.0);
        });
        pm
    };
    let magenta = Rgba::rgb(255, 0, 255);
    let (plain, haloed) = (draw(Default::default()), draw(TextHalo { on: true, color: Some(magenta), width: 10.0, damaged: false }));
    let inked = |p: &tiny_skia::PremultipliedColorU8| {
        let is = |c: Rgba| p.red() == c.r() && p.green() == c.g() && p.blue() == c.b();
        is(RED) || is(INK)
    };
    assert!(haloed.pixels().iter().any(|p| p.red() == 255 && p.green() == 0 && p.blue() == 255));
    for (before, after) in plain.pixels().iter().zip(haloed.pixels()) {
        assert!(!inked(before) || before == after, "{before:?} became {after:?}");
    }
}
