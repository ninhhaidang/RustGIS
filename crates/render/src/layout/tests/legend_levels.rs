//! The weight and colour of each level of a legend's texts (#3676).

use super::*;
use rustgis_map::layout::{LegendLevel, LegendStyles};

const RED: Rgba = Rgba::rgb(220, 0, 0);
const BLUE: Rgba = Rgba::rgb(0, 0, 220);

fn level(bold: Option<bool>, color: Option<Rgba>) -> LegendLevel {
    LegendLevel { bold, color }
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
            LegendRow::Head(name) => width(name, LEGEND_NAME_PT, false),
            LegendRow::Class(_, entry) => width(&entry.label, LEGEND_LABEL_PT, true),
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
