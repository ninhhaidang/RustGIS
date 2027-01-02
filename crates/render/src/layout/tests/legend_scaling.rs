//! How large a legend draws its point symbols and how far apart its rows are (#3736).

use super::*;
use rustgis_map::layout::{LegendLinePatch, LegendScaling, LegendSizes};

const RED: Rgba = Rgba::rgb(255, 0, 0);

/// A square's side is this much of its marker's size, and its symbol's row at least 1.2 times that size.
const DRAWN: f32 = 0.886;

/// A point layer drawn as a red square marker of `side` points.
fn squares(side: f32) -> Map {
    let s = rustgis_map::Symbol {
        size: side,
        fill: RED,
        stroke_width: 0.0,
        marker: rustgis_map::Marker::Square,
        ..rustgis_map::Symbol::default_for(GeometryType::Point, 0)
    };
    point_legend_map(|l| l.renderer = rustgis_map::Renderer::Single(s))
}

/// Proportional red circles 10 to 40 points across.
fn sized() -> Map {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, Value};
    let mut ds = Dataset::new("Towns", GeometryType::Point, vec![Field::new("n", FieldType::Double)]);
    for n in [1.0, 9.0] {
        ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Float(n)]);
    }
    let base = rustgis_map::Symbol { fill: RED, stroke_width: 0.0, ..rustgis_map::Symbol::default_for(GeometryType::Point, 0) };
    let mut map = Map::new("m");
    let id = map.add_dataset(ds);
    map.layer_mut(id).unwrap().renderer = rustgis_map::Renderer::Proportional {
        field: "n".into(),
        base,
        min_size: 10.0,
        max_size: 40.0,
        min: 1.0,
        max: 9.0,
        legend_values: Vec::new(),
    };
    map
}

fn scaling(points_with_text: bool, point_scale: f64, row_gap: f64) -> LegendScaling {
    LegendScaling { points_with_text, point_scale, row_gap, ..LegendScaling::USUAL }
}

/// A legend's options with its `scaling`, its text `size` times the default.
fn with(scaling: LegendScaling, size: f32, sizes: LegendSizes) -> LegendOptions<'static> {
    let patch = Patch { scaling, ..Patch::default() };
    LegendOptions { patch, size, text_size: f64::from(size) * LEGEND_TEXT_PT, sizes, ..opts(true) }
}

/// The legend of `map` in a white picture 400 points square, a pixel a point, and the size it fitted.
fn drawn(map: &Map, opts: LegendOptions, fit: LegendFit, height: f32) -> (Pixmap, f32) {
    let mut pm = Pixmap::new(400, 400).unwrap();
    pm.fill(tiny_skia::Color::WHITE);
    let size = crate::canvas::with_canvas(&mut pm, |c| {
        let r = Rect::from_xywh(0.0, 0.0, 400.0, height).unwrap();
        legend_missing(c, r, map, (("", ""), 1, fit), None, opts, INK, 1.0).1.unwrap().size
    });
    (pm, size)
}

/// The columns and rows of pixels, first to last, that `is` finds.
fn found(pm: &Pixmap, is: impl Fn(u8, u8, u8) -> bool) -> (u32, u32, u32, u32) {
    let on = |x: u32, y: u32| pm.pixel(x, y).is_some_and(|p| is(p.red(), p.green(), p.blue()));
    let xs: Vec<u32> = (0..pm.width()).filter(|&x| (0..pm.height()).any(|y| on(x, y))).collect();
    let ys: Vec<u32> = (0..pm.height()).filter(|&y| (0..pm.width()).any(|x| on(x, y))).collect();
    (xs[0], xs[xs.len() - 1], ys[0], ys[ys.len() - 1])
}

fn red(r: u8, g: u8, b: u8) -> bool {
    r > 200 && g < 60 && b < 60
}

fn dark(r: u8, g: u8, b: u8) -> bool {
    r < 120 && g < 120 && b < 120
}

fn heights(map: &Map, opts: &LegendOptions) -> Vec<f32> {
    let rows = legend_rows(map, None, opts);
    let sides = symbol_sides(&rows, opts.scale);
    let sizes = RowSizes::of(&rows, &sides, opts.size, opts.look());
    Measured::new(&rows, &sides, &sizes).heights.to_vec()
}

#[test]
fn point_symbols_follow_the_text_and_the_scale_with_their_row_and_column() {
    let map = squares(10.0);
    let mut wrong = Vec::new();
    for (given, size, side) in [
        (LegendScaling::USUAL, 2.0, 10.0),
        (scaling(true, 1.0, 1.0), 1.0, 10.0),
        (scaling(true, 1.0, 1.0), 2.0, 20.0),
        (scaling(true, 1.5, 1.0), 2.0, 30.0),
        (scaling(false, 4.0, 1.0), 1.0, 40.0),
        (scaling(false, 0.5, 1.0), 1.0, 5.0),
    ] {
        let options = with(given, size, LegendSizes::Rows);
        let height = heights(&map, &options)[0];
        let (pm, _) = drawn(&map, options, LegendFit::Manual, 400.0);
        let (x0, x1, y0, y1) = found(&pm, red);
        let name = found(&pm, dark).0;
        let off = |pixels: u32| (pixels as f32 - side * DRAWN).abs() > 1.5;
        if off(x1 + 1 - x0) || off(y1 + 1 - y0) || name <= x1 || height < side || y1 as f32 > height {
            wrong.push((given, size, (x0, x1, y0, y1), name, height));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn nested_sizes_grow_as_the_markers_do_and_stay_in_their_block() {
    let map = sized();
    let tall = |given| {
        let options = with(given, 1.0, LegendSizes::Nested);
        let block = heights(&map, &options).iter().sum::<f32>();
        let (pm, _) = drawn(&map, options, LegendFit::Manual, 400.0);
        let (x0, x1, y0, y1) = found(&pm, red);
        assert!(y1 as f32 <= block, "{y1} in {block}");
        (x1 - x0, y1 - y0)
    };
    let (once, twice) = (tall(LegendScaling::USUAL), tall(scaling(false, 2.0, 1.0)));
    assert!(twice.0.abs_diff(2 * once.0) <= 2 && twice.1.abs_diff(2 * once.1) <= 2, "{once:?} {twice:?}");
}

/// Symbols that follow the text shrink with it, so a fit measures them at each size it tries.
#[test]
fn a_fit_shrinks_the_symbols_that_follow_the_text() {
    let map = squares(30.0);
    let fitted = |with_text| drawn(&map, with(scaling(with_text, 1.0, 1.0), 2.0, LegendSizes::Rows), LegendFit::AdjustSize, 45.0);
    let (pm, size) = fitted(true);
    assert_eq!(size, 1.25, "a row of 36 points at the default text fits 45");
    let (_, _, y0, y1) = found(&pm, red);
    assert!(((y1 + 1 - y0) as f32 - 30.0 * size * DRAWN).abs() <= 1.5, "{size}: {y0} to {y1}");
    assert_eq!(fitted(false).1, 2.0, "one that keeps its size leaves the text alone");
}

#[test]
fn a_row_gap_moves_the_rows_of_layers_and_classes_apart_and_nothing_else() {
    let map = classes_map(3);
    let at = |gap| heights(&map, &with(scaling(false, 1.0, gap), 1.0, LegendSizes::Rows));
    // The layer's name, then its classes.
    let grown: Vec<f32> = at(2.0).iter().zip(at(1.0)).map(|(b, a)| b - a).collect();
    assert_eq!(grown, [0.0, LEGEND_ROW, LEGEND_ROW, LEGEND_ROW]);
    assert_eq!(at(2.0)[1], 2.0 * LEGEND_ROW, "a plain row's height doubles");
    // The rows are drawn where they are measured.
    let (one, two) = (squares(9.0), with(scaling(false, 1.0, 3.0), 1.0, LegendSizes::Rows));
    let (_, _, y0, y1) = found(&drawn(&one, two, LegendFit::Manual, 400.0).0, red);
    assert!((y0 + y1 + 1).abs_diff(3 * LEGEND_ROW as u32) <= 1, "in the middle of a row three times as tall: {y0} to {y1}");
}

#[test]
fn closer_rows_stop_short_of_running_into_each_other() {
    let gap = |map: &Map, sizes, gap| heights(map, &with(scaling(false, 1.0, gap), 1.0, sizes));
    // A small symbol's row comes down to what its text needs, a larger one's to a point more than it
    // takes, and one its row just holds stays.
    let row = |side| gap(&squares(side), LegendSizes::Rows, 0.5)[0];
    let text = text::styled_clearance(LEGEND_NAME_PT * 1.33, text::Face::default());
    assert!((row(4.0) - text).abs() < 1e-3 && (LEGEND_NAME_PT * 1.33..LEGEND_ROW).contains(&text), "{} {text}", row(4.0));
    assert!((row(11.5) - 14.8).abs() < 1e-3, "{}", row(11.5));
    assert_eq!(gap(&squares(40.0), LegendSizes::Rows, 0.5), gap(&squares(40.0), LegendSizes::Rows, 1.0));
    let nested = |g| gap(&sized(), LegendSizes::Nested, g);
    assert_eq!(nested(0.5), nested(1.0));
    let apart = nested(2.0).iter().sum::<f32>() - nested(1.0).iter().sum::<f32>();
    assert_eq!(apart, LEGEND_ROW, "round the block, not in it");
}

/// A line or area layer drawn in one red symbol, its line `width` points wide, over `under`.
fn stroked(gt: GeometryType, width: f32, under: Option<f32>) -> Map {
    let s =
        rustgis_map::Symbol { stroke: RED, stroke_width: width, fill: Rgba::rgb(255, 255, 255), ..rustgis_map::Symbol::default_for(gt, 0) };
    shape_legend_map(gt, |l| {
        l.renderer = rustgis_map::Renderer::Single(s);
        l.line_strokes = under.into_iter().chain([width]).filter(|_| under.is_some()).map(|w| plain_stroke(RED, w)).collect();
    })
}

/// The legend of `map` in a white picture 1000 by 600 pixels, 8 pixels a point.
fn drawn_large(map: &Map, options: LegendOptions) -> Pixmap {
    let mut pm = Pixmap::new(1000, 600).unwrap();
    pm.fill(tiny_skia::Color::WHITE);
    crate::canvas::with_canvas(&mut pm, |c| {
        legend(c, Rect::from_xywh(0.0, 0.0, 1000.0, 600.0).unwrap(), map, ("", 1), None, options, 8.0);
    });
    pm
}

/// Closer rows never cut a line's or an area's swatch: it has as many rows of ink as at the usual gap.
#[test]
fn closer_rows_keep_the_ink_of_wide_outlines_and_lines() {
    let mut cut = Vec::new();
    for (what, map, line) in [
        ("an outline of 4 points", stroked(GeometryType::Polygon, 4.0, None), LegendLinePatch::Zigzag),
        ("a straight line of 14", stroked(GeometryType::Polyline, 14.0, None), LegendLinePatch::Straight),
        ("a zigzag of 4 in a casing of 6", stroked(GeometryType::Polyline, 4.0, Some(6.0)), LegendLinePatch::Zigzag),
    ] {
        let rows = |gap| {
            let mut options = with(scaling(false, 1.0, gap), 1.0, LegendSizes::Rows);
            options.patch.line = line;
            let (_, _, y0, y1) = found(&drawn_large(&map, options), red);
            y1 + 1 - y0
        };
        if rows(0.5).abs_diff(rows(1.0)) > 1 {
            cut.push((what, rows(0.5), rows(1.0)));
        }
    }
    assert!(cut.is_empty(), "{cut:?}");
}

/// The faces texts are tried in: the default, and families whose cedilla or accents reach as far as
/// any letter. One that isn't installed is left out, and said.
fn faces() -> Vec<(&'static str, text::Face)> {
    let mut faces = vec![("the default", text::Face::default())];
    crate::families::installed();
    for name in ["DejaVu Sans", "Georgia"] {
        let face = legend_face(rustgis_map::layout::FontFamily::default(), Some(name));
        if face.family.is_some() {
            faces.push((name, face));
        } else {
            eprintln!("skipped: {name} is not installed");
        }
    }
    faces
}

/// The runs of rows with ink, from the first to the last of each, in a legend in `face` at the least
/// gap of point layers called `names`, their symbols not seen on the paper, at 8 pixels a point.
fn text_runs(names: &[&str], wrap: Option<f64>, face: text::Face) -> Vec<(u32, u32)> {
    let white = Rgba::rgb(255, 255, 255);
    let s = rustgis_map::Symbol { size: 3.0, fill: white, stroke: white, ..rustgis_map::Symbol::default_for(GeometryType::Point, 0) };
    let mut map = Map::new("m");
    for name in names.iter().rev() {
        let mut ds = rustgis_data::Dataset::new(*name, GeometryType::Point, Vec::new());
        ds.push(Some(rustgis_data::Geometry::Point(Coord::new(0.0, 0.0))), Vec::new());
        let id = map.add_dataset(ds);
        map.layer_mut(id).unwrap().renderer = rustgis_map::Renderer::Single(s);
    }
    let pm = drawn_large(&map, LegendOptions { wrap, face, ..with(scaling(false, 1.0, 0.5), 1.0, LegendSizes::Rows) });
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for y in (0..600).filter(|&y| (0..1000).any(|x| pm.pixel(x, y).is_some_and(|p| p.green() < 250))) {
        match runs.last_mut() {
            Some(run) if run.1 + 1 == y => run.1 = y,
            _ => runs.push((y, y)),
        }
    }
    runs
}

#[test]
fn closer_rows_keep_a_descender_off_the_accent_under_it() {
    // An accent can be a run of its own over its letter.
    let mut touching = Vec::new();
    for (name, face) in faces() {
        let runs = |names: &[&str]| text_runs(names, None, face);
        let both = runs(&["Praça", "Área"]);
        if both.len() != runs(&["Praça"]).len() + runs(&["Área"]).len() {
            touching.push((name, both));
        }
    }
    assert!(touching.is_empty(), "{touching:?}");
}

#[test]
fn closer_rows_keep_names_of_two_lines_apart_as_their_lines_are() {
    for (name, face) in faces() {
        let runs = text_runs(&["xoxo xoxo", "oxox oxox"], Some(7.0), face);
        let between: Vec<u32> = runs.windows(2).map(|w| w[1].0 - w[0].1).collect();
        assert_eq!(between.len(), 3, "{name}: two names of two lines: {runs:?}");
        assert!(between[1] + 1 >= between[0].max(between[2]), "{name}: {between:?}");
    }
}

/// The largest symbol and scale stay within what a legend draws, and a wrong value draws as usual.
#[test]
fn the_edges_keep_a_legend_within_its_limits() {
    let largest = with(scaling(true, 4.0, 1.0), 11.0, LegendSizes::Rows);
    assert_eq!(heights(&squares(3000.0), &largest), [2048.0]);
    let half = heights(&squares(3000.0), &with(scaling(false, 0.5, 1.0), 1.0, LegendSizes::Rows))[0];
    assert!((half - 1800.0).abs() < 0.1, "cut after the scale: {half}");
    let nested = heights(&sized(), &with(scaling(true, 4.0, 1.0), 100.0, LegendSizes::Nested));
    assert!(nested.iter().all(|h| h.is_finite() && *h < 4000.0), "{nested:?}");
    for (given, kept) in [(0.0, 0.5), (1e308, 4.0), (f64::NAN, 1.0), (f64::INFINITY, 1.0), (-1.0, 0.5)] {
        assert_eq!(scaling(false, given, 1.0).kept().point_scale, kept, "{given}");
    }
    assert_eq!((scaling(false, 1.0, 0.0).kept().row_gap, scaling(false, 1.0, 9.0).kept().row_gap), (0.5, 3.0));
}
