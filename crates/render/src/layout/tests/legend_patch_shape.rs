//! The shape of the patches a legend draws for areas (#3835).

use super::*;
use rustgis_map::layout::LegendPatchShape;

/// A polygon layer drawn in one red symbol, its outline `outline` points wide in blue.
fn red_polygon(outline: f32, fills: Vec<rustgis_map::fills::FillLayer>) -> Map {
    let red = Rgba::rgb(255, 0, 0);
    let fill = rustgis_map::Symbol {
        fill: red,
        stroke: Rgba::rgb(0, 0, 255),
        stroke_width: outline,
        ..rustgis_map::Symbol::default_for(GeometryType::Polygon, 0)
    };
    shape_legend_map(GeometryType::Polygon, |l| {
        l.renderer = rustgis_map::Renderer::Single(fill);
        l.fill_layers = fills;
    })
}

fn patch(width: f32, height: f32, shape: LegendPatchShape) -> Patch {
    Patch { width, height, shape, ..Patch::default() }
}

/// The legend of `map` in a 300 × 300 box at 4 pixels a point, drawn on white.
fn drawn(map: &Map, patch: Patch) -> Pixmap {
    let mut pm = Pixmap::new(1200, 1200).unwrap();
    pm.fill(tiny_skia::Color::WHITE);
    let opts = LegendOptions { patch, ..opts(true) };
    crate::canvas::with_canvas(&mut pm, |c| legend(c, Rect::from_xywh(0.0, 0.0, 1200.0, 1200.0).unwrap(), map, ("", 1), None, opts, 4.0));
    pm
}

fn is_red(pm: &Pixmap, x: u32, y: u32) -> bool {
    pm.pixel(x, y).is_some_and(|p| p.red() > 200 && p.green() < 60 && p.blue() < 60)
}

/// The box (left, top, right, bottom) of the pixels `on` holds for, the far sides included.
fn bounds(pm: &Pixmap, on: impl Fn(u32, u32) -> bool) -> (u32, u32, u32, u32) {
    let mut b = (u32::MAX, u32::MAX, 0, 0);
    for y in 0..pm.height() {
        for x in 0..pm.width() {
            if on(x, y) {
                b = (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y));
            }
        }
    }
    assert!(b.0 <= b.2, "nothing drawn");
    b
}

/// The red pixels of `shaped` within the box the red rectangle patch of the same sides takes:
/// whether its corners, its middle and the middles of its sides are red.
fn probes(map: &Map, width: f32, height: f32, shape: LegendPatchShape) -> (usize, bool, usize) {
    let rect = drawn(map, patch(width, height, LegendPatchShape::Rectangle));
    let (l, t, r, b) = bounds(&rect, |x, y| is_red(&rect, x, y));
    let pm = drawn(map, patch(width, height, shape));
    let (cx, cy) = ((l + r) / 2, (t + b) / 2);
    let corners = [(l + 1, t + 1), (r - 1, t + 1), (l + 1, b - 1), (r - 1, b - 1)];
    let sides = [(l + 1, cy), (r - 1, cy), (cx, t + 1), (cx, b - 1)];
    let count = |at: [(u32, u32); 4]| at.iter().filter(|(x, y)| is_red(&pm, *x, *y)).count();
    (count(corners), is_red(&pm, cx, cy), count(sides))
}

#[test]
fn a_rectangle_patch_fills_its_corners() {
    assert_eq!(probes(&red_polygon(0.0, Vec::new()), 16.0, 9.0, LegendPatchShape::Rectangle), (4, true, 4));
}

#[test]
fn a_rounded_patch_leaves_its_corners_empty() {
    let map = red_polygon(0.0, Vec::new());
    assert_eq!(probes(&map, 16.0, 9.0, LegendPatchShape::Rounded), (0, true, 4));
    // A quarter of the 36 px shorter side: two rows into the fill, the arc starts about 2 px in.
    // A radius half or twice that would start under 1 px in, or past 7.
    let rect = drawn(&map, patch(16.0, 9.0, LegendPatchShape::Rectangle));
    let (l, t, r, _) = bounds(&rect, |x, y| is_red(&rect, x, y));
    let pm = drawn(&map, patch(16.0, 9.0, LegendPatchShape::Rounded));
    let first = (l..=r).find(|&x| is_red(&pm, x, t + 2)).unwrap();
    assert!((1..=4).contains(&(first - l)), "{} px in", first - l);
}

#[test]
fn a_circle_patch_is_as_wide_as_its_shorter_side_in_the_middle() {
    let map = red_polygon(0.0, Vec::new());
    // Wider than tall: the ends of the patch and its corners stay empty, its top and bottom don't.
    assert_eq!(probes(&map, 16.0, 9.0, LegendPatchShape::Circle), (0, true, 2));
    for (width, height, side) in [(16.0, 9.0, 36), (9.0, 16.0, 36), (20.0, 20.0, 80)] {
        let pm = drawn(&map, patch(width, height, LegendPatchShape::Circle));
        let (l, t, r, b) = bounds(&pm, |x, y| is_red(&pm, x, y));
        let rect = drawn(&map, patch(width, height, LegendPatchShape::Rectangle));
        let (rl, rt, rr, rb) = bounds(&rect, |x, y| is_red(&rect, x, y));
        // As wide as tall, the shorter side's pixels, less the soft edge.
        assert!((r - l + 1).abs_diff(side) <= 2 && (b - t + 1).abs_diff(side) <= 2, "{width}x{height}: {} x {}", r - l + 1, b - t + 1);
        assert!((l + r).abs_diff(rl + rr) <= 2 && (t + b).abs_diff(rt + rb) <= 2, "{width}x{height}: off the middle");
    }
}

#[test]
fn a_patchs_hatch_and_stacked_fills_stay_within_its_shape() {
    use rustgis_map::fills::{FillLayer, FillPattern};
    // A red solid layer under blue hatching.
    let solid = FillLayer { level: None, color: Some(Rgba::rgb(255, 0, 0)), pattern: FillPattern::Solid };
    let hatch = FillLayer { color: Some(Rgba::rgb(0, 0, 255)), ..FillLayer::hatch(45.0, 3.0, 0.8) };
    let fills = vec![solid, hatch];
    let map = red_polygon(0.0, fills);
    for shape in [LegendPatchShape::Rounded, LegendPatchShape::Circle] {
        let rect = drawn(&map, patch(30.0, 30.0, LegendPatchShape::Rectangle));
        let pm = drawn(&map, patch(30.0, 30.0, shape));
        let in_a_fill = |pm: &Pixmap, x: u32, y: u32| pm.pixel(x, y).is_some_and(|p| p.red().abs_diff(p.blue()) > 60);
        let (l, t, r, b) = bounds(&rect, |x, y| in_a_fill(&rect, x, y));
        for (x, y) in [(l + 2, t + 2), (r - 2, t + 2), (l + 2, b - 2), (r - 2, b - 2)] {
            assert!(!in_a_fill(&pm, x, y), "{shape:?}: ink at the corner ({x}, {y})");
        }
        let blue = (l..=r)
            .flat_map(|x| (t..=b).map(move |y| (x, y)))
            .filter(|&(x, y)| pm.pixel(x, y).is_some_and(|p| p.blue() > 200 && p.red() < 60));
        assert!(blue.count() > 20, "{shape:?}: no hatch");
    }
}

#[test]
fn a_patchs_outline_follows_its_shape_and_stays_in_its_row() {
    let map = red_polygon(3.0, Vec::new());
    let blue = |pm: &Pixmap, x: u32, y: u32| pm.pixel(x, y).is_some_and(|p| p.blue() > 200 && p.red() < 60);
    let rect = drawn(&map, patch(30.0, 30.0, LegendPatchShape::Rectangle));
    let (l, t, r, b) = bounds(&rect, |x, y| blue(&rect, x, y));
    for shape in [LegendPatchShape::Rounded, LegendPatchShape::Circle] {
        let pm = drawn(&map, patch(30.0, 30.0, shape));
        assert!(!blue(&pm, l + 2, t + 2), "{shape:?}: a square corner");
        // Each shape's top is the rectangle's, in the middle: its outline starts there too.
        let top = (t..=b).find(|&y| blue(&pm, (l + r) / 2, y)).unwrap();
        assert!(top - t <= 2, "{shape:?}: the outline starts {} px down", top - t);
        let (_, st, _, sb) = bounds(&pm, |x, y| blue(&pm, x, y));
        assert!(st >= t && sb <= b, "{shape:?}: {st}..{sb} past {t}..{b}");
    }
}

/// The pixels of a legend that aren't the white page.
fn inked(pm: &Pixmap) -> usize {
    pm.pixels().iter().filter(|p| (p.red(), p.green(), p.blue()) != (255, 255, 255)).count()
}

#[test]
fn raster_class_and_geometry_less_patches_take_the_shape() {
    let table = shape_legend_map(GeometryType::None, |_| {});
    for map in [classes_map(3), table] {
        let rect = inked(&drawn(&map, patch(30.0, 30.0, LegendPatchShape::Rectangle)));
        let circle = inked(&drawn(&map, patch(30.0, 30.0, LegendPatchShape::Circle)));
        // A circle leaves about a fifth of a 120 px square empty, in each patch.
        assert!(rect > circle + 2000, "{rect} and {circle}");
    }
}

#[test]
fn line_and_point_rows_keep_their_look_whatever_the_area_shape() {
    let line = rustgis_map::Symbol { stroke_width: 2.0, ..rustgis_map::Symbol::default_for(GeometryType::Polyline, 0) };
    let lines = shape_legend_map(GeometryType::Polyline, |l| l.renderer = rustgis_map::Renderer::Single(line));
    let points = point_legend_map(|_| {});
    for map in [&lines, &points] {
        let rect = drawn(map, patch(16.0, 9.0, LegendPatchShape::Rectangle));
        assert_eq!(rect.data(), drawn(map, patch(16.0, 9.0, LegendPatchShape::Circle)).data());
    }
}
