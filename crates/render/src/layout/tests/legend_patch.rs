//! The size of the patches a legend draws for lines and polygons (#3559).

use super::*;

/// A polygon layer drawn in one red symbol with no outline, so its patch is a plain red box.
fn red_polygon() -> Map {
    let red = Rgba::rgb(255, 0, 0);
    let fill = rustgis_map::Symbol { fill: red, stroke_width: 0.0, ..rustgis_map::Symbol::default_for(GeometryType::Polygon, 0) };
    shape_legend_map(GeometryType::Polygon, |l| l.renderer = rustgis_map::Renderer::Single(fill))
}

/// The legend of `map` in a 300 × 300 box at `ppp` pixels a point, its patches `patch` points
/// across, its text `size` times the default.
fn drawn(map: &Map, patch: Patch, size: f32, ppp: f32) -> Pixmap {
    let side = (300.0 * ppp) as u32;
    let mut pm = Pixmap::new(side, side).unwrap();
    pm.fill(tiny_skia::Color::WHITE);
    let opts = LegendOptions { patch, size, text_size: f64::from(size) * LEGEND_TEXT_PT, ..opts(true) };
    crate::canvas::with_canvas(&mut pm, |c| {
        legend(c, Rect::from_xywh(0.0, 0.0, side as f32, side as f32).unwrap(), map, ("", 1), None, opts, f64::from(ppp))
    });
    pm
}

/// The pixels, across and down, the red patch's box takes: its outline's edge pixels aren't red, so
/// a box of `w` × `h` pixels shows `w - 2` × `h - 2`, which this adds back.
fn red_box(pm: &Pixmap) -> (usize, usize) {
    let red = |x: u32, y: u32| pm.pixel(x, y).is_some_and(|p| (p.red(), p.green(), p.blue()) == (255, 0, 0));
    let across = (0..pm.width()).filter(|&x| (0..pm.height()).any(|y| red(x, y))).count();
    let down = (0..pm.height()).filter(|&y| (0..pm.width()).any(|x| red(x, y))).count();
    (across + 2, down + 2)
}

fn patch(width: f32, height: f32) -> Patch {
    Patch { width, height, ..Patch::default() }
}

#[test]
fn the_default_patch_is_the_one_legends_always_had() {
    let default = Patch::default();
    assert_eq!(
        (f64::from(default.width), f64::from(default.height)),
        (rustgis_map::layout::LEGEND_PATCH_WIDTH_PT, rustgis_map::layout::LEGEND_PATCH_HEIGHT_PT)
    );
    assert_eq!(default.row(1.0), LEGEND_ROW);
    assert_eq!(default.row(2.0), 2.0 * LEGEND_ROW);
    // At the default, the box is 9 points of the row's 15, as it always was.
    assert_eq!(red_box(&drawn(&red_polygon(), default, 1.0, 1.0)), (16, 9));
}

#[test]
fn a_patch_is_drawn_at_its_width_and_height() {
    let map = red_polygon();
    assert_eq!(red_box(&drawn(&map, patch(32.0, 9.0), 1.0, 1.0)), (32, 9));
    assert_eq!(red_box(&drawn(&map, patch(16.0, 24.0), 1.0, 1.0)), (16, 24));
    assert_eq!(red_box(&drawn(&map, patch(4.0, 3.0), 1.0, 1.0)), (4, 3));
    // At two pixels a point, the same patch takes twice the pixels.
    assert_eq!(red_box(&drawn(&map, patch(20.0, 12.0), 1.0, 2.0)), (40, 24));
}

#[test]
fn a_patch_follows_the_legends_text_size_with_the_rest() {
    let map = red_polygon();
    assert_eq!(
        patch(16.0, 9.0).across(2.0, 1.0),
        PatchSize { width: 32.0, height: 18.0, shape: Default::default(), line: Default::default() }
    );
    assert_eq!(red_box(&drawn(&map, patch(20.0, 12.0), 2.0, 1.0)), (40, 24));
}

#[test]
fn a_line_patch_takes_the_patch_width_and_bends_within_its_height() {
    let blue = Rgba::rgb(0, 0, 255);
    let line = rustgis_map::Symbol { stroke: blue, stroke_width: 1.0, ..rustgis_map::Symbol::default_for(GeometryType::Polyline, 0) };
    let map = shape_legend_map(GeometryType::Polyline, |l| l.renderer = rustgis_map::Renderer::Single(line));
    let box_of = |patch: Patch| {
        let pm = drawn(&map, patch, 1.0, 1.0);
        let on = |x: u32, y: u32| pm.pixel(x, y).is_some_and(|p| p.blue() > 200 && p.red() < 100);
        let across = (0..pm.width()).filter(|&x| (0..pm.height()).any(|y| on(x, y))).count();
        let down = (0..pm.height()).filter(|&y| (0..pm.width()).any(|x| on(x, y))).count();
        (across, down)
    };
    let (wide, _) = box_of(patch(40.0, 9.0));
    let (narrow, _) = box_of(patch(16.0, 9.0));
    assert!(wide >= narrow + 15, "{narrow} and {wide} px across");
    let (_, tall) = box_of(patch(16.0, 30.0));
    let (_, short) = box_of(patch(16.0, 9.0));
    assert!(tall > short + 5, "{short} and {tall} px down");
}

#[test]
fn a_patch_sets_the_height_of_line_and_polygon_rows_only() {
    let polygon = red_polygon();
    let points = point_legend_map(|l| {
        l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol {
            size: 4.0,
            stroke_width: 0.0,
            ..rustgis_map::Symbol::default_for(GeometryType::Point, 0)
        })
    });
    let heights = |map: &Map, patch: Patch| {
        let rows = legend_rows(map, None, &LegendOptions { patch, ..opts(true) });
        let sides = symbol_sides(&rows, 1e6);
        let sizes = RowSizes::of(&rows, &sides, 1.0, patch);
        Measured::new(&rows, &sides, &sizes).heights.to_vec()
    };
    // A polygon layer's name beside its patch: one row, as tall as its patch and what it has around.
    assert_eq!(heights(&polygon, patch(16.0, 9.0)), [LEGEND_ROW]);
    assert_eq!(heights(&polygon, patch(16.0, 18.0)), [LEGEND_ROW + 9.0]);
    assert_eq!(heights(&polygon, patch(16.0, 3.0)), [LEGEND_ROW]);
    assert_eq!(heights(&polygon, patch(100.0, 100.0)), [LEGEND_ROW + 91.0]);
    // A point layer's row is its symbol's, whatever the patch.
    assert_eq!(heights(&points, patch(16.0, 9.0)), heights(&points, patch(16.0, 60.0)));
}

#[test]
fn a_patch_sets_the_height_of_a_classified_rasters_class_rows() {
    let map = classes_map(5);
    let heights = |patch: Patch| {
        let rows = legend_rows(&map, None, &LegendOptions { patch, ..opts(true) });
        let sides = symbol_sides(&rows, 1e6);
        let sizes = RowSizes::of(&rows, &sides, 1.0, patch);
        Measured::new(&rows, &sides, &sizes).heights.to_vec()
    };
    let default = heights(patch(16.0, 9.0));
    let tall = heights(patch(16.0, 18.0));
    assert_eq!(default.len(), tall.len());
    // Each of the five classes grows by what the patch does; the layer's name row, with no patch, doesn't.
    let grown: Vec<f32> = default.iter().zip(&tall).map(|(d, t)| t - d).collect();
    assert_eq!(grown.iter().filter(|g| **g == 9.0).count(), 5, "{grown:?}");
    assert!(grown.iter().all(|g| *g == 0.0 || *g == 9.0), "{grown:?}");
    assert!(tall.iter().filter(|h| **h == LEGEND_ROW + 9.0).count() >= 5, "{tall:?}");
}

#[test]
fn a_wider_patch_widens_the_column_and_a_point_symbol_keeps_its_own_size() {
    let column = |patch: Patch, size: f32, sides: &[f32]| swatch_column(sides.iter().copied(), (patch, size));
    assert_eq!(column(Patch::default(), 1.0, &[]), LEGEND_SWATCH);
    assert_eq!(column(patch(32.0, 9.0), 1.0, &[0.0, 10.0]), 32.0);
    assert_eq!(column(patch(32.0, 9.0), 2.0, &[]), 64.0);
    // A point symbol wider than the patch widens it; one narrower doesn't narrow it.
    assert_eq!(column(patch(16.0, 9.0), 1.0, &[40.0]), 40.0);
    assert_eq!(column(patch(40.0, 9.0), 1.0, &[24.0]), 40.0);
}

#[test]
fn a_taller_or_wider_patch_needs_more_room_to_fit() {
    let map = red_polygon();
    let rows = legend_rows(&map, None, &opts(true));
    let fit = |patch: Patch, room: (f32, f32)| fit_legend_patched(&rows, patch, (1, LegendFit::Manual), room, (1e6, LEGEND_TEXT_PT));
    let room = (200.0, LEGEND_ROW);
    assert!(fit(Patch::default(), room).fits());
    assert!(fit(patch(16.0, 9.0), room).fits());
    assert!(fit(patch(16.0, 30.0), room).too_tall);
    let wide = fit(patch(100.0, 9.0), (60.0, 100.0));
    assert!(wide.too_wide && !wide.too_tall, "{wide:?}");
    // The sizes the engine measures for the same legend are the drawing's.
    let shrinks = fit_legend_patched(&rows, patch(16.0, 30.0), (1, LegendFit::AdjustSize), room, (1e6, LEGEND_TEXT_PT));
    assert!(shrinks.text_size < LEGEND_TEXT_PT, "{shrinks:?}");
}
