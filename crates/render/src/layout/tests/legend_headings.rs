//! A legend's headings (#5196): each over a block of the layers and classes it names, in the map's
//! order within it; what none names first; blocks kept whole in a column when they fit in one.

use super::*;
use rustgis_map::layout::LegendHeading;

/// A heading `text` over `classes` of the layer `layer` and the `layers` named.
fn heading(text: &str, layers: &[&str], (layer, classes): (&str, &[&str])) -> LegendHeading {
    let mut h = LegendHeading { text: text.into(), layers: layers.iter().map(|l| l.to_string()).collect(), ..Default::default() };
    if !classes.is_empty() {
        h.classes.insert(layer.into(), classes.iter().map(|c| c.to_string()).collect());
    }
    h
}

/// The rows of `map`'s legend under `headings`, as `# <heading>`, `head <name>` and class labels,
/// and what the headings name that no row under them shows.
fn rows_of(map: &Map, o: &LegendOptions, headings: &[LegendHeading]) -> (Vec<String>, Vec<String>) {
    let (rows, _, unshown) = legend_rows_headed(map, None, o, (headings, None));
    let rows = rows
        .iter()
        .map(|r| match r {
            LegendRow::Heading(h) => format!("# {h}"),
            LegendRow::Head(name, ..) => format!("head {name}"),
            LegendRow::Class(_, e, _) => e.label.clone(),
            _ => "other".into(),
        })
        .collect();
    (rows, unshown)
}

/// The issue's case: two headings over four classes of one layer, given out of the map's order,
/// draw two blocks, each under its heading, the classes in the map's order within it; a heading is
/// bold, a little larger than a layer's name.
#[test]
fn a_legend_draws_each_heading_over_its_block_in_the_maps_order() {
    // Four classes, c0 to c3, and the fallback row left out.
    let map = rows_map(6);
    let o = LegendOptions { hide_other: true, ..opts(true) };
    let headings = [heading("Cenozoic", &[], ("pts", &["c2", "c0"])), heading("Mesozoic", &[], ("PTS", &["c3", "c1"]))];
    LINES_DRAWN.set(Some(Vec::new()));
    let mut pm = Pixmap::new(600, 600).unwrap();
    crate::canvas::with_canvas(&mut pm, |c| {
        let r = Rect::from_xywh(0.0, 0.0, 600.0, 600.0).unwrap();
        legend_headed(c, r, &map, (("Legend", ""), 1, LegendFit::Manual, (&headings, None)), None, o, INK, 1.0, false);
    });
    let lines = LINES_DRAWN.take().unwrap_or_default();
    let texts: Vec<&str> = lines.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(texts, ["Legend", "Cenozoic", "pts", "c0", "c2", "Mesozoic", "pts", "c1", "c3"]);
    let px = |s: &str| lines.iter().find(|(t, _)| t == s).map_or(0.0, |l| l.1);
    assert!((px("Cenozoic") - px("pts") * LEGEND_HEADING_PT / LEGEND_NAME_PT).abs() < 1e-4, "{lines:?}");
    // Each heading's row is taller than a row, so the blocks stand apart.
    let (rows, ..) = legend_rows_headed(&map, None, &o, (&headings, None));
    let sides = symbol_sides(&rows, 1e6);
    let sizes = RowSizes::of(&rows, &sides, 1.0, o.look());
    assert_eq!(Measured::new(&rows, &sides, &sizes).heights.first().copied(), Some(LEGEND_ROW * LEGEND_TITLE_ROWS));
    assert!(rows_of(&map, &o, &headings).1.is_empty());
}

/// A legend without headings lists and draws its rows as before: the same lines, at the same sizes
/// and places, as the drawing gave them before headings were added (taken from it).
#[test]
fn a_legend_without_headings_draws_as_before() {
    let map = rows_map(6);
    let (rows, unshown) = rows_of(&map, &opts(true), &[]);
    assert_eq!((rows, unshown.len()), (vec!["head pts".to_string(), "c0".into(), "c1".into(), "c2".into(), "c3".into(), "c99".into()], 0));
    LINES_AT.set(Some(Vec::new()));
    let mut pm = Pixmap::new(300, 300).unwrap();
    crate::canvas::with_canvas(&mut pm, |c| {
        let r = Rect::from_xywh(0.0, 0.0, 300.0, 300.0).unwrap();
        legend_headed(c, r, &map, (("Legend", ""), 2, LegendFit::Manual, (&[], None)), None, opts(true), INK, 1.0, false);
    });
    let at = |t: &str, x: f32, y: f32, px: f32| (t.to_string(), x, y, px);
    let drawn: Vec<_> =
        LINES_AT.take().unwrap_or_default().into_iter().map(|(t, x, y, px)| at(&t, round(x), round(y), round(px))).collect();
    // The second column starts past the first's texts, as wide as this computer's font draws them.
    let second = drawn.iter().find(|(t, ..)| t == "c2").unwrap().1;
    assert!(second > FIRST_LABELS_AT + 11.31, "{drawn:?}");
    let expected = EXPECTED_AS_BEFORE;
    assert_eq!(drawn, expected.map(|(t, x, y, px)| at(t, x.unwrap_or(second), y, px)), "{drawn:?}");
}

/// `v` to two decimals, so a drawing's places compare exactly.
fn round(v: f32) -> f32 {
    (v * 100.0).round() / 100.0
}

/// Where the first column's labels start in [`EXPECTED_AS_BEFORE`].
const FIRST_LABELS_AT: f32 = 28.0;

/// What [`a_legend_without_headings_draws_as_before`] drew before headings were added: each line's
/// text, its place across (`None` in the second column, which the font's widths move), its place
/// down and its size.
const EXPECTED_AS_BEFORE: [(&str, Option<f32>, f32, f32); 7] = [
    ("Legend", Some(0.0), 7.5, 15.96),
    ("pts", Some(0.0), 27.0, 11.97),
    ("c0", Some(FIRST_LABELS_AT), 42.0, 11.31),
    ("c1", Some(FIRST_LABELS_AT), 57.0, 11.31),
    ("c2", None, 27.0, 11.31),
    ("c3", None, 42.0, 11.31),
    ("c99", None, 57.0, 11.31),
];

/// What no heading names keeps its place before the first; a class named goes under its heading
/// over the one naming its layer; a heading with nothing under it is left out, and what a heading
/// names that the legend doesn't show under it is said, never dropped unsaid.
#[test]
fn headings_keep_the_rest_first_and_say_what_they_cannot_show() {
    let map = rows_map(6);
    let o = opts(true);
    let (rows, unshown) = rows_of(&map, &o, &[heading("Late", &[], ("pts", &["c1"]))]);
    assert_eq!((rows, unshown.len()), (["head pts", "c0", "c2", "c3", "c99", "# Late", "head pts", "c1"].map(String::from).to_vec(), 0));
    // The class's heading over its layer's, whichever comes first.
    let both = [heading("All", &["PTS"], ("", &[])), heading("One", &[], ("pts", &["c0"]))];
    assert_eq!(rows_of(&map, &o, &both).0, ["# All", "head pts", "c1", "c2", "c3", "c99", "# One", "head pts", "c0"]);
    // Without names, no layer's name over its classes in either block.
    assert_eq!(rows_of(&map, &opts(false), &both).0, ["# All", "c1", "c2", "c3", "c99", "# One", "c0"]);
    // A layer the map hasn't, a class the layer doesn't list or the legend hides, and a layer an
    // earlier heading takes: the heading with nothing under it goes, and each is said.
    let mut hidden = rustgis_map::layout::HiddenClasses::default();
    hidden.by_layer.insert("pts".into(), ["c2".to_string()].into());
    let o = LegendOptions { hidden_classes: &hidden, ..opts(true) };
    let lost = [
        heading("Gone", &["roads", "pts"], ("pts", &["c2", "c9"])),
        heading("Taken", &[], ("pts", &["c0"])),
        heading("Again", &["pts"], ("", &[])),
    ];
    let (rows, unshown) = rows_of(&map, &o, &lost);
    assert_eq!(rows, ["# Gone", "head pts", "c1", "c3", "c99", "# Taken", "head pts", "c0"]);
    assert_eq!(
        unshown,
        ["\"Gone\": layer 'roads'", "\"Gone\": class 'c2' of 'pts'", "\"Gone\": class 'c9' of 'pts'", "\"Again\": layer 'pts'"]
    );
}

/// Blocks are laid in columns as rows are: a block that fits in a column isn't split, though the
/// rows would balance better split; one taller than a column flows on, its heading kept with the
/// first entry under it.
#[test]
fn a_block_stays_whole_in_a_column_unless_taller_than_one() {
    let map = rows_map(6);
    let o = LegendOptions { hide_other: true, ..opts(true) };
    let headings = [heading("A", &[], ("pts", &["c0"])), heading("B", &[], ("pts", &["c1", "c2", "c3"]))];
    let (rows, ..) = legend_rows_headed(&map, None, &o, (&headings, None));
    let sides = symbol_sides(&rows, 1e6);
    let sizes = RowSizes::of(&rows, &sides, 1.0, o.look());
    let m = Measured::new(&rows, &sides, &sizes);
    // # A, pts, c0 | # B, pts, c1, c2, c3: not # B at the foot of the first column.
    assert_eq!(balanced(m, 2, f32::INFINITY).0, [0, 3]);
    // In columns too short for block B, it flows on: its heading stays with its layer's name and
    // first class.
    let (starts, fits) = flow(m, 3, LEGEND_ROW * 3.5, LEGEND_ROW * 3.5);
    assert_eq!((starts, fits), (vec![0, 3, 6], true));
}

/// The rows of `map`'s legend under `headings` with `o`, measured at their size.
fn measured_rows<'a>(map: &'a Map, o: &LegendOptions<'a>, headings: &'a [LegendHeading]) -> (Vec<LegendRow<'a>>, Vec<f32>, RowSizes) {
    let (rows, ..) = legend_rows_headed(map, None, o, (headings, None));
    let sides = symbol_sides(&rows, 1e6);
    let sizes = RowSizes::of(&rows, &sides, 1.0, o.look());
    (rows, sides, sizes)
}

/// Balanced in two columns of a box 200 points high, a block that fits in one stays whole: the
/// height tried to balance them isn't what a column holds.
#[test]
fn a_block_that_fits_the_room_stays_whole_when_balanced() {
    let map = rows_map(6);
    let o = LegendOptions { hide_other: true, ..opts(true) };
    let headings = [heading("H", &[], ("pts", &["c0", "c1", "c2", "c3"]))];
    let (rows, sides, sizes) = measured_rows(&map, &o, &headings);
    assert_eq!(rows.len(), 6);
    let m = Measured::new(&rows, &sides, &sizes);
    assert!(m.heights.iter().sum::<f32>() < 200.0, "{:?}", m.heights);
    let (starts, tallest) = balanced(m, 2, 200.0);
    assert_eq!((starts, drawn_starts(m, 2, tallest, 200.0)), (vec![0], vec![0]));
    // Taller than the room, it flows on, its heading with the layer's name and first class.
    assert_eq!(drawn_starts(m, 2, balanced(m, 2, 50.0).1, 50.0), [0, 3]);
}

/// A heading naming a layer and every class of it shows the layer: nothing is said.
#[test]
fn a_heading_naming_a_layer_and_all_its_classes_says_nothing() {
    let map = rows_map(6);
    let o = LegendOptions { hide_other: true, ..opts(true) };
    let headings = [heading("All", &["pts"], ("pts", &["c0", "c1", "c2", "c3"]))];
    let (rows, unshown) = rows_of(&map, &o, &headings);
    assert_eq!((rows, unshown), (["# All", "head pts", "c0", "c1", "c2", "c3"].map(String::from).to_vec(), Vec::<String>::new()));
}

/// Nested sizes make one row: a heading naming one of their labels takes the row, and says nothing.
#[test]
fn a_heading_naming_nested_sizes_takes_their_row() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, Value};
    let mut map = Map::new("m");
    let mut d = Dataset::new("towns", GeometryType::Point, vec![Field::new("n", FieldType::Double)]);
    for n in [1.0, 9.0] {
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Float(n)]);
    }
    let id = map.add_dataset(d);
    let base = rustgis_map::Symbol { size: 6.0, ..rustgis_map::Symbol::default_for(GeometryType::Point, 0) };
    let l = map.layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Proportional {
        field: "n".into(),
        base,
        min_size: 10.0,
        max_size: 60.0,
        min: 1.0,
        max: 9.0,
        legend_values: Vec::new(),
    };
    let sized: Vec<String> = l.with_size_legend(l.renderer.legend()).into_iter().filter(|e| e.sized).map(|e| e.label).collect();
    assert!(sized.len() > 1, "{sized:?}");
    let headings = [heading("Sizes", &[], ("towns", &[sized[0].as_str()]))];
    let nested = LegendOptions { sizes: rustgis_map::layout::LegendSizes::Nested, ..opts(true) };
    let (rows, _, unshown) = legend_rows_headed(&map, None, &nested, (&headings, None));
    let heading_at = rows.iter().position(|r| matches!(r, LegendRow::Heading(_)));
    let sizes_at = rows.iter().position(|r| matches!(r, LegendRow::Sizes(..)));
    assert!(heading_at.is_some() && heading_at < sizes_at, "{heading_at:?} {sizes_at:?}");
    assert!(unshown.is_empty(), "{unshown:?}");
    // Named under two headings, the row stays whole under the first; the second's size is said.
    let headings = [heading("Small", &[], ("towns", &[sized[0].as_str()])), heading("Large", &[], ("towns", &[sized[1].as_str()]))];
    let (rows, _, unshown) = legend_rows_headed(&map, None, &nested, (&headings, None));
    let titles: Vec<&str> = rows.iter().filter_map(|r| if let LegendRow::Heading(t) = r { Some(&**t) } else { None }).collect();
    assert_eq!(titles, ["Small"]);
    assert_eq!(rows.iter().filter(|r| matches!(r, LegendRow::Sizes(..))).count(), 1);
    assert_eq!(unshown, [format!("\"Large\": class '{}' of 'towns'", sized[1])]);
}

/// A heading is drawn only with room for the first entry under it, a layer's name with its row.
#[test]
fn a_heading_without_room_for_its_first_entry_is_not_drawn() {
    let map = rows_map(6);
    let o = LegendOptions { hide_other: true, ..opts(true) };
    let headings = [heading("H", &["pts"], ("", &[]))];
    let (rows, sides, sizes) = measured_rows(&map, &o, &headings);
    let heights = Measured::new(&rows, &sides, &sizes).heights.to_vec();
    let h = |room: f32| {
        LINES_DRAWN.set(Some(Vec::new()));
        let mut pm = Pixmap::new(300, 300).unwrap();
        crate::canvas::with_canvas(&mut pm, |c| {
            let r = Rect::from_xywh(0.0, 0.0, 300.0, room).unwrap();
            legend_headed(c, r, &map, (("", ""), 1, LegendFit::Manual, (&headings, None)), None, o, INK, 1.0, false);
        });
        LINES_DRAWN.take().unwrap_or_default().into_iter().map(|(t, _)| t).collect::<Vec<_>>()
    };
    let [heading, name, class] = [0, 1, 2].map(|i| heights[i]);
    assert_eq!(h(heading + name + class * 0.5), Vec::<String>::new());
    assert_eq!(h(heading + name + class), ["H", "pts", "c0"]);
}

/// A heading over a WMS or WMTS layer is drawn only with room for one row of its picture's pixels
/// under the layer's name, as the name alone is.
#[test]
fn a_heading_over_a_legend_picture_needs_a_row_of_its_pixels() {
    let map = rows_map(6);
    let o = LegendOptions { hide_other: true, ..opts(true) };
    let pic = std::sync::Arc::new(rustgis_tiles::cache::Payload::Image(Pixmap::new(40, 60).unwrap()));
    let rows = vec![LegendRow::Heading("H".into()), LegendRow::Head("web".into(), None), LegendRow::Picture(pic, "web")];
    let sides = symbol_sides(&rows, 1e6);
    let sizes = RowSizes::of(&rows, &sides, 1.0, o.look());
    let heights = Measured::new(&rows, &sides, &sizes).heights.to_vec();
    // A pixel of the picture is a point, drawn at a pixel a point.
    let (heading, name, pixel) = (heights[0], heights[1], o.size);
    let drawn = |room: f32| {
        LINES_DRAWN.set(Some(Vec::new()));
        let mut pm = Pixmap::new(300, 300).unwrap();
        crate::canvas::with_canvas(&mut pm, |c| {
            let r = Rect::from_xywh(0.0, 0.0, 300.0, room).unwrap();
            let (m, mut none) = (Measured::new(&rows, &sides, &sizes), Default::default());
            legend_column(c, r, m, (true, 0.0), &map, &o, INK, 1.0, (Pass::Ink, &mut none));
        });
        LINES_DRAWN.take().unwrap_or_default().into_iter().map(|(t, _)| t).collect::<Vec<_>>()
    };
    assert_eq!(drawn(heading + name + pixel * 0.5), Vec::<String>::new());
    assert_eq!(drawn(heading + name + pixel * 1.5), ["H", "web"]);
}

/// A column no wider than a legend picture's indent draws none of the picture, so a heading over
/// it isn't drawn however tall the room, with or without the layer's name between them.
#[test]
fn a_heading_over_a_legend_picture_with_no_width_to_draw_in_is_not_drawn() {
    let map = rows_map(6);
    let o = LegendOptions { hide_other: true, ..opts(true) };
    let pic = std::sync::Arc::new(rustgis_tiles::cache::Payload::Image(Pixmap::new(40, 60).unwrap()));
    for rows in [
        vec![LegendRow::Heading("H".into()), LegendRow::Head("web".into(), None), LegendRow::Picture(pic.clone(), "web")],
        vec![LegendRow::Heading("H".into()), LegendRow::Picture(pic.clone(), "web")],
    ] {
        let sides = symbol_sides(&rows, 1e6);
        let sizes = RowSizes::of(&rows, &sides, 1.0, o.look());
        LINES_DRAWN.set(Some(Vec::new()));
        let mut pm = Pixmap::new(300, 300).unwrap();
        crate::canvas::with_canvas(&mut pm, |c| {
            // The picture's indent, six points, is the whole column.
            let r = Rect::from_xywh(0.0, 0.0, 6.0 * o.size, 300.0).unwrap();
            let (m, mut none) = (Measured::new(&rows, &sides, &sizes), Default::default());
            legend_column(c, r, m, (true, 0.0), &map, &o, INK, 1.0, (Pass::Ink, &mut none));
        });
        let drawn = LINES_DRAWN.take().unwrap_or_default().into_iter().map(|(t, _)| t).collect::<Vec<_>>();
        assert_eq!(drawn, Vec::<String>::new(), "{} rows", rows.len());
    }
}

/// A manual legend's block taller than its room is split across its columns, as drawn: measured in
/// that room, it fits, not taller than the block. Without the room, it is measured whole.
#[test]
fn a_block_split_in_the_room_is_measured_as_drawn() {
    let mut map = rows_map(6);
    let headings = [heading("H", &[], ("pts", &["c0", "c1", "c2", "c3"]))];
    let asked = LegendAsked {
        all_classes: true,
        hide_other: true,
        show_no_data: false,
        layer_names: true,
        text_size: 9.0,
        exclude: &[],
        layer_order: &[],
        column_breaks: &[],
        one_row: false,
        labels: &NO_LABELS,
        class_labels: &NO_CLASS_LABELS,
        hidden_classes: &NO_HIDDEN_CLASSES,
        headings: &headings,
        class_details: None,
        patches: &NO_PATCHES,
        show_counts: false,
        sizes: Default::default(),
        patch: (16.0, 9.0),
        scaling: Default::default(),
        font: Default::default(),
        styles: Default::default(),
        wrap: None,
        ground: None,
    };
    let room = 50.0 / PT_PER_MM;
    let ((_, whole), _) = legend_size_asked_unshown_mm(&mut map, 1e6, &asked, 2, f64::INFINITY).unwrap();
    let ((_, split), _) = legend_size_asked_unshown_mm(&mut map, 1e6, &asked, 2, room).unwrap();
    assert!(whole > room, "{whole} {room}");
    assert!(split <= room, "{split} {room}");
}
