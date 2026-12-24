//! The weight and colour of each level of a legend's texts (#3676).

use super::*;
use rustgis_map::layout::{LegendLevel, LegendStyles};

const RED: Rgba = Rgba::rgb(220, 0, 0);
const BLUE: Rgba = Rgba::rgb(0, 0, 220);

fn level(bold: Option<bool>, color: Option<Rgba>) -> LegendLevel {
    LegendLevel { bold, color, size: None }
}

/// The legend of `map` titled `title` over `subtitle` in a blue ink, a pixel a point.
fn drawn(map: &Map, (title, subtitle): (&str, &str), styles: LegendStyles) -> Pixmap {
    let mut pm = Pixmap::new(300, 300).unwrap();
    pm.fill(tiny_skia::Color::WHITE);
    crate::canvas::with_canvas(&mut pm, |c| {
        let r = Rect::from_xywh(0.0, 0.0, 300.0, 300.0).unwrap();
        legend_missing(c, r, map, ((title, subtitle), 1, LegendFit::Manual), None, LegendOptions { styles, ..opts(true) }, BLUE, 1.0);
    });
    pm
}

/// Whether a pixel of mostly `color` is between the rows `ys`, right of `left`.
fn inked(pm: &Pixmap, color: Rgba, left: u32, ys: std::ops::Range<f32>) -> bool {
    let near = |p: tiny_skia::PremultipliedColorU8| {
        let red = p.red() > 150 && p.green() < 90 && p.blue() < 90;
        let blue = p.blue() > 150 && p.red() < 90 && p.green() < 90;
        if color == RED { red } else { blue }
    };
    (ys.start as u32..ys.end as u32).any(|y| (left..pm.width()).any(|x| pm.pixel(x, y).is_some_and(near)))
}

/// The bands of a titled legend of [`classes_map`]: its title, its layer's name and its labels.
fn bands() -> [std::ops::Range<f32>; 3] {
    let title = LEGEND_ROW * LEGEND_TITLE_ROWS;
    [0.0..title, title..title + LEGEND_ROW, title + LEGEND_ROW..title + 4.0 * LEGEND_ROW]
}

/// Right of a class's swatch, whose colour is the layer's.
const LABELS_FROM: u32 = 28;

#[test]
fn each_level_is_drawn_in_its_own_colour_and_the_others_in_the_ink() {
    let map = classes_map(3);
    let red = level(None, Some(RED));
    let none = LegendLevel::default();
    for (i, styles) in [
        LegendStyles { title: red, layer: none, label: none, ..Default::default() },
        LegendStyles { title: none, layer: red, label: none, ..Default::default() },
        LegendStyles { title: none, layer: none, label: red, ..Default::default() },
    ]
    .into_iter()
    .enumerate()
    {
        let pm = drawn(&map, ("Legend", ""), styles);
        for (j, ys) in bands().into_iter().enumerate() {
            let left = if j == 2 { LABELS_FROM } else { 0 };
            assert_eq!(inked(&pm, RED, left, ys.clone()), i == j, "level {i}, band {j}");
            assert_eq!(inked(&pm, BLUE, left, ys), i != j, "level {i}, band {j}");
        }
    }
}

#[test]
fn a_one_symbol_layers_name_takes_the_layer_levels_colour_and_the_subtitle_keeps_the_ink() {
    let map = shape_legend_map(GeometryType::Polygon, |_| {});
    let red = level(None, Some(RED));
    let pm = drawn(&map, ("", "Subtitle"), LegendStyles { title: red, layer: red, label: red, ..Default::default() });
    assert!(inked(&pm, BLUE, 0, 0.0..LEGEND_ROW) && !inked(&pm, RED, 0, 0.0..LEGEND_ROW), "the subtitle");
    assert!(inked(&pm, RED, 22, LEGEND_ROW..2.0 * LEGEND_ROW), "the layer's name");
}

#[test]
fn a_levels_weight_is_drawn_and_unset_is_as_it_always_was() {
    let map = classes_map(3);
    let plain = drawn(&map, ("Legend", ""), LegendStyles::default());
    let own = LegendStyles {
        title: level(Some(true), None),
        layer: level(Some(true), None),
        label: level(Some(false), None),
        ..Default::default()
    };
    assert!(drawn(&map, ("Legend", ""), own).data() == plain.data(), "each level's own weight, asked for");
    for (i, styles) in [
        LegendStyles { title: level(Some(false), None), ..Default::default() },
        LegendStyles { layer: level(Some(false), None), ..Default::default() },
        LegendStyles { label: level(Some(true), None), ..Default::default() },
    ]
    .into_iter()
    .enumerate()
    {
        let pm = drawn(&map, ("Legend", ""), styles);
        for (j, ys) in bands().into_iter().enumerate() {
            let band = |p: &Pixmap| {
                (ys.start.ceil() as u32..ys.end as u32)
                    .flat_map(|y| (0..p.width()).map(move |x| (x, y)))
                    .map(|(x, y)| p.pixel(x, y))
                    .collect::<Vec<_>>()
            };
            assert_eq!(band(&pm) != band(&plain), i == j, "level {i}, band {j}");
        }
    }
}

#[test]
fn a_rows_text_is_measured_in_its_levels_weight() {
    let measured = |map: &Map, styles: LegendStyles| -> Vec<f32> {
        let look = Look { styles, ..Look::default() };
        legend_rows(map, None, &opts(true)).iter().map(|row| row.text_width(1.0, look)).collect()
    };
    let width = |label: &str, pt: f32, bold: bool| text::measure_in(label, pt, text::Face { bold, ..Default::default() });
    // A one-symbol layer's name: regular unless the level is bold.
    let polygons = shape_legend_map(GeometryType::Polygon, |_| {});
    let name = polygons.layers[0].name.clone();
    for (asked, bold) in [(None, false), (Some(false), false), (Some(true), true)] {
        let styles = LegendStyles { layer: level(asked, None), ..Default::default() };
        assert_eq!(measured(&polygons, styles), [width(&name, LEGEND_NAME_PT, bold)], "{asked:?}");
    }
    // A name over classes: bold unless the level isn't; the labels the other way round.
    let classes = classes_map(3);
    let rows = legend_rows(&classes, None, &opts(true));
    let styles = LegendStyles { layer: level(Some(false), None), label: level(Some(true), None), ..Default::default() };
    for (row, got) in rows.iter().zip(measured(&classes, styles)) {
        let expected = match row {
            LegendRow::Head(name, ..) => width(name, LEGEND_NAME_PT, false),
            LegendRow::Class(_, entry, _) => width(&entry.label, LEGEND_LABEL_PT, true),
            _ => panic!("a raster drawn by classes lists its name and its classes"),
        };
        assert_eq!(got, expected);
    }
}

/// The title wraps in the weight it is drawn in (#3129): a box that holds it regular on one line
/// takes two for it in bold.
#[test]
fn a_title_wraps_in_its_levels_weight() {
    let title = "Population density per square kilometre";
    let wide = |bold| f64::from(text::measure_in(title, LEGEND_TITLE_PT * legend_size(9.0), text::Face { bold, ..Default::default() }));
    assert!(wide(true) > wide(false) + 4.0, "the bold is wider");
    let box_mm = (wide(false) + 2.0) / PT_PER_MM;
    let block = |bold| legend_title_block_in_mm(title, (box_mm, 100.0), 9.0, ((Default::default(), None), level(bold, None)));
    assert_eq!(block(Some(false)), legend_title_mm(9.0));
    assert!(block(None) > legend_title_mm(9.0) && block(Some(true)) == block(None));
}

fn sized(size: f64) -> LegendLevel {
    LegendLevel { size: Some(size), ..Default::default() }
}

/// The heights of the rows of `map`'s legend at its default size, drawn as `look`.
fn row_heights(map: &Map, opts: &LegendOptions<'_>, look: Look) -> Vec<f32> {
    let rows = legend_rows(map, None, opts);
    let sides = symbol_sides(&rows, opts.scale);
    let sizes = RowSizes::of(&rows, &sides, 1.0, look);
    Measured::new(&rows, &sides, &sizes).heights.to_vec()
}

fn with(styles: LegendStyles) -> Look {
    Look { styles, ..Look::default() }
}

#[test]
fn a_level_at_its_own_size_draws_as_unset() {
    let own = LegendStyles { title: sized(1.0), layer: sized(1.0), label: sized(1.0), ..Default::default() };
    for map in [classes_map(3), shape_legend_map(GeometryType::Polygon, |_| {})] {
        let plain = drawn(&map, ("Legend", "Subtitle"), LegendStyles::default());
        assert!(drawn(&map, ("Legend", "Subtitle"), own).data() == plain.data());
    }
}

#[test]
fn a_larger_title_is_drawn_taller_and_its_rows_start_under_it() {
    let map = classes_map(3);
    let title = LEGEND_ROW * LEGEND_TITLE_ROWS;
    let styles = LegendStyles { title: LegendLevel { size: Some(2.0), ..level(None, Some(RED)) }, ..Default::default() };
    let pm = drawn(&map, ("Legend", ""), styles);
    let inked_rows: Vec<u32> = (0..300).filter(|&y| inked(&pm, RED, 0, y as f32..y as f32 + 1.0)).collect();
    let tall = inked_rows.last().unwrap() - inked_rows.first().unwrap();
    assert!(tall > 15, "the title's ink at twice its size: {tall}");
    let styles = LegendStyles { title: sized(2.0), layer: level(None, Some(RED)), ..Default::default() };
    let pm = drawn(&map, ("Legend", ""), styles);
    assert!(!inked(&pm, RED, 0, 0.0..2.0 * title), "nothing of the rows over the title's block");
    assert!(inked(&pm, RED, 0, 2.0 * title..2.0 * title + LEGEND_ROW), "the layer's name under it");
}

/// A larger title wraps at the size it is drawn at, and the box's height counts its taller lines.
#[test]
fn a_titles_size_is_what_it_wraps_and_is_measured_at() {
    let title = "Population density";
    let wide = f64::from(text::measure_in(title, LEGEND_TITLE_PT * legend_size(9.0), text::Face { bold: true, ..Default::default() }));
    let box_mm = (wide + 2.0) / PT_PER_MM;
    let block = |level, h| legend_title_block_in_mm(title, (box_mm, h), 9.0, ((Default::default(), None), level));
    assert_eq!(block(LegendLevel::default(), 100.0), legend_title_mm(9.0));
    assert!(block(sized(2.0), 100.0) > 2.0 * legend_title_mm(9.0) + 1.0, "two lines at twice the size");
    // A box with no height for the second line gives the first its taller block alone.
    assert!((block(sized(2.0), 1.0) - 2.0 * legend_title_mm(9.0)).abs() < 1e-9);
    assert_eq!(block(sized(0.5), 100.0), legend_title_mm(9.0), "a smaller title keeps the block");
}

#[test]
fn a_larger_level_makes_its_rows_taller_and_its_text_wider() {
    let classes = classes_map(3);
    let r = LEGEND_ROW;
    let labels = with(LegendStyles { label: sized(1.5), ..Default::default() });
    assert_eq!(row_heights(&classes, &opts(true), labels), [r, 1.5 * r, 1.5 * r, 1.5 * r]);
    let names = with(LegendStyles { layer: sized(2.0), ..Default::default() });
    assert_eq!(row_heights(&classes, &opts(true), names), [2.0 * r, r, r, r]);
    let polygons = shape_legend_map(GeometryType::Polygon, |_| {});
    assert_eq!(row_heights(&polygons, &opts(true), names), [2.0 * r]);
    for row in legend_rows(&classes, None, &opts(true)) {
        if let LegendRow::Class(_, entry, _) = &row {
            assert_eq!(row.text_width(1.0, labels), text::measure_in(&entry.label, LEGEND_LABEL_PT * 1.5, Default::default()));
        }
    }
    let name = &polygons.layers[0].name;
    let rows = legend_rows(&polygons, None, &opts(true));
    assert_eq!(rows[0].text_width(1.0, names), text::measure_in(name, LEGEND_NAME_PT * 2.0, Default::default()));
}

#[test]
fn a_smaller_level_keeps_its_rows_height() {
    let classes = classes_map(3);
    let small = LegendStyles { layer: sized(0.5), label: sized(0.5), ..Default::default() };
    assert_eq!(row_heights(&classes, &opts(true), with(small)), [LEGEND_ROW; 4]);
    for row in legend_rows(&classes, None, &opts(true)) {
        if let LegendRow::Class(_, entry, _) = &row {
            assert_eq!(row.text_width(1.0, with(small)), text::measure_in(&entry.label, LEGEND_LABEL_PT * 0.5, Default::default()));
        }
    }
    assert!(drawn(&classes, ("", ""), small).data() != drawn(&classes, ("", ""), LegendStyles::default()).data());
}

/// A patch taller than the larger text holds its row's height itself.
#[test]
fn a_tall_patch_keeps_its_row() {
    let polygons = shape_legend_map(GeometryType::Polygon, |_| {});
    let patch = Patch::new(20.0, 60.0);
    let look = Look { patch, ..with(LegendStyles { layer: sized(1.5), ..Default::default() }) };
    assert_eq!(row_heights(&polygons, &opts(true), look), [patch.row(1.0)]);
}

/// In one row every entry is as tall as the tallest, a larger name among them.
#[test]
fn a_legend_in_one_row_takes_the_larger_levels_height() {
    let polygons = shape_legend_map(GeometryType::Polygon, |_| {});
    let one = LegendOptions { one_row: true, ..opts(true) };
    let heights = row_heights(&polygons, &one, with(LegendStyles { layer: sized(2.0), ..Default::default() }));
    assert_eq!(heights.iter().copied().fold(0.0, f32::max), 2.0 * LEGEND_ROW);
}

#[test]
fn a_fit_picks_its_size_by_the_larger_rows() {
    let classes = classes_map(3);
    let rows = legend_rows(&classes, None, &opts(true));
    let picked =
        |styles| fit_legend_patched(&rows, with(styles), (1, LegendFit::AdjustSize), (500.0, 4.0 * LEGEND_ROW), (1e6, 9.0)).text_size;
    assert_eq!(picked(LegendStyles::default()), 9.0);
    assert!(picked(LegendStyles { label: sized(1.5), ..Default::default() }) < 7.0);
}

/// The help and the user guide say a legend's layer names are drawn at its `textSize` and its
/// class labels at 17/18 of it, so a `labelSizeFactor` of 18/17 brings the labels to it (#4210).
/// Measured as the layout measures the rows, at a text size of 24 points; the next test checks the
/// sizes they are drawn at.
#[test]
fn class_labels_are_drawn_at_17_18_of_the_text_size_as_documented() {
    // A legend's rows are drawn `textSize` / 9 times their default size.
    assert_eq!(rustgis_map::layout::LEGEND_TEXT_PT, 9.0);
    let (size, look) = (24.0 / 9.0, with(LegendStyles::default()));
    let near = |a: f32, b: f32| (a - b).abs() < 1e-3 * b.max(1.0);
    let classes = classes_map(3);
    let mut labels = 0;
    for row in legend_rows(&classes, None, &opts(true)) {
        if let LegendRow::Class(_, entry, _) = &row {
            let want = text::measure_in(&entry.label, 24.0 * 17.0 / 18.0, Default::default());
            assert!(near(row.text_width(size, look), want), "{}: {} for {want}", entry.label, row.text_width(size, look));
            labels += 1;
        }
    }
    assert_eq!(labels, 3);
    // A one-symbol layer's name, drawn regular as a class label is, at the text size itself.
    let polygons = shape_legend_map(GeometryType::Polygon, |_| {});
    let rows = legend_rows(&polygons, None, &opts(true));
    let want = text::measure_in(&polygons.layers[0].name, 24.0, Default::default());
    assert!(near(rows[0].text_width(size, look), want), "{} for {want}", rows[0].text_width(size, look));
}

/// What a legend draws at a text size of 24 points, line by line: a layer's name at 24 points, its
/// class labels and the subtitle at 17/18 of that, the title at 4/3, as the help and the user guide
/// say (#4210).
#[test]
fn a_legend_draws_its_names_labels_and_subtitle_at_the_documented_sizes() {
    let classes = classes_map(3);
    let o = LegendOptions { size: 24.0 / 9.0, text_size: 24.0, ..opts(true) };
    LINES_DRAWN.set(Some(Vec::new()));
    let mut pm = Pixmap::new(600, 600).unwrap();
    crate::canvas::with_canvas(&mut pm, |c| {
        let r = Rect::from_xywh(0.0, 0.0, 600.0, 600.0).unwrap();
        legend_missing(c, r, &classes, (("Legend", "Sub"), 1, LegendFit::Manual), None, o, BLUE, 1.0);
    });
    let lines = LINES_DRAWN.take().unwrap_or_default();
    let px = |s: &str| lines.iter().find(|(t, _)| t == s).map(|l| l.1).unwrap_or_else(|| panic!("{s} not drawn: {lines:?}"));
    let near = |a: f32, b: f32| (a - b).abs() < 1e-4 * b;
    let name = px(&classes.layers[0].name);
    let labels: Vec<_> = legend_rows(&classes, None, &o)
        .into_iter()
        .filter_map(|row| if let LegendRow::Class(_, entry, _) = row { Some(entry.label) } else { None })
        .collect();
    assert_eq!(labels.len(), 3);
    for label in &labels {
        assert!(near(px(label), name * 17.0 / 18.0), "{label}: {} with the name at {name}, want 17/18 of it", px(label));
    }
    assert!(near(px("Sub"), name * 17.0 / 18.0), "subtitle: {} with the name at {name}, want 17/18 of it", px("Sub"));
    assert!(near(px("Legend"), name * 4.0 / 3.0), "title: {} with the name at {name}, want 4/3 of it", px("Legend"));
    // At the default text size the layer name is drawn 9/24 as large: the size follows textSize.
    LINES_DRAWN.set(Some(Vec::new()));
    crate::canvas::with_canvas(&mut pm, |c| {
        let r = Rect::from_xywh(0.0, 0.0, 600.0, 600.0).unwrap();
        legend_missing(c, r, &classes, (("Legend", "Sub"), 1, LegendFit::Manual), None, opts(true), BLUE, 1.0);
    });
    let default = LINES_DRAWN.take().unwrap_or_default();
    let at_9 = default.iter().find(|(t, _)| *t == classes.layers[0].name).map(|l| l.1).unwrap();
    assert!(near(at_9, name * 9.0 / 24.0), "{at_9} against {name}");
}
