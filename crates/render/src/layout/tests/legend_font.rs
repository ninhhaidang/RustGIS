//! A legend's texts drawn and measured in a family of its own (#3639).

use super::*;

const SERIF: text::Face = text::Face { bold: false, italic: false, serif: true, family: None };

/// A polygon layer drawn in one symbol.
fn polygons() -> Map {
    shape_legend_map(GeometryType::Polygon, |_| {})
}

/// The legend of `map` titled `title` over `subtitle`, a pixel a point, its texts in `face`.
fn drawn(map: &Map, (title, subtitle): (&str, &str), face: text::Face) -> Pixmap {
    let mut pm = Pixmap::new(300, 300).unwrap();
    pm.fill(tiny_skia::Color::WHITE);
    crate::canvas::with_canvas(&mut pm, |c| {
        let r = Rect::from_xywh(0.0, 0.0, 300.0, 300.0).unwrap();
        legend_missing(c, r, map, ((title, subtitle), 1, LegendFit::Manual), None, LegendOptions { face, ..opts(true) }, INK, 1.0);
    });
    pm
}

/// Whether two pictures differ between the rows `ys`, right of `left`.
fn differ(a: &Pixmap, b: &Pixmap, left: u32, ys: std::ops::Range<f32>) -> bool {
    (ys.start as u32..ys.end as u32).any(|y| (left..a.width()).any(|x| a.pixel(x, y) != b.pixel(x, y)))
}

#[test]
fn the_title_the_subtitle_and_a_layers_name_are_drawn_in_the_face() {
    if !crate::fonts::serif_available() {
        return;
    }
    let map = polygons();
    let (sans, serif) = (drawn(&map, ("Mapa Legend", "Quagmire"), text::Face::default()), drawn(&map, ("Mapa Legend", "Quagmire"), SERIF));
    let title = LEGEND_ROW * LEGEND_TITLE_ROWS;
    assert!(differ(&sans, &serif, 0, 0.0..title), "the title");
    assert!(differ(&sans, &serif, 0, title..title + LEGEND_ROW), "the subtitle");
    // Right of the patch, which no face changes.
    assert!(differ(&sans, &serif, 18, title + LEGEND_ROW..title + 2.0 * LEGEND_ROW), "the layer's name");
}

#[test]
fn a_name_over_classes_and_their_labels_are_drawn_in_the_face() {
    if !crate::fonts::serif_available() {
        return;
    }
    let map = classes_map(3);
    let (sans, serif) = (drawn(&map, ("", ""), text::Face::default()), drawn(&map, ("", ""), SERIF));
    assert!(differ(&sans, &serif, 0, 0.0..LEGEND_ROW), "the name over the classes");
    assert!(differ(&sans, &serif, 22, LEGEND_ROW..4.0 * LEGEND_ROW), "the classes' labels");
}

#[test]
fn a_rows_text_is_measured_in_the_face() {
    if !crate::fonts::serif_available() {
        return;
    }
    let map = classes_map(3);
    let rows = legend_rows(&map, None, &opts(true));
    // Each row is held to the face's own measure rather than to differing from the sans: a text
    // can be as wide in both, as digits are in some families.
    for row in &rows {
        let (label, pt, bold) = match row {
            LegendRow::Head(name, ..) => (name.as_ref(), LEGEND_NAME_PT, true),
            LegendRow::Class(_, entry, _) => (entry.label.as_str(), LEGEND_LABEL_PT, false),
            _ => panic!("a raster drawn by classes lists its name and its classes"),
        };
        assert_eq!(
            row.text_width(1.0, Look { face: SERIF, ..Look::default() }),
            text::measure_in(label, pt, text::Face { bold, ..SERIF }),
            "{label}"
        );
    }
    // The measures the fit and the drawing lay rows out by take it.
    let sides = symbol_sides(&rows, 1e6);
    let look = Look { face: SERIF, ..Look::default() };
    let sizes = RowSizes::of(&rows, &sides, 1.0, look);
    let width = measure(Measured::new(&rows, &sides, &sizes), 1).0;
    let plain = RowSizes::of(&rows, &sides, 1.0, Look::default());
    let sans = measure(Measured::new(&rows, &sides, &plain), 1).0;
    assert_ne!(width, sans);
    // In a room between the two, the fit says the wider face's rows are too wide, and not the
    // other's.
    let room = (width + sans) / 2.0;
    let fit = |look: Look| fit_legend_patched(&rows, look, (1, LegendFit::Manual), (room, 1e4), (1e6, LEGEND_TEXT_PT)).too_wide;
    assert_eq!((fit(look), fit(Look::default())), (width > sans, sans > width), "{width} and {sans}");
}
