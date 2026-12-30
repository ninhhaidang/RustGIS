//! A legend's line rows drawn straight rather than as a zigzag, and what a patch keeps of a line's
//! stacked strokes (#3736).

use super::*;
use rustgis_map::layout::{LayerPatches, LegendLinePatch, LegendPatch, LegendPatchShape, LegendPatches, PatchForm};
use rustgis_map::{LineMark, LineMarkers, LineStroke};

const RED: Rgba = Rgba::rgb(255, 0, 0);
const BLUE: Rgba = Rgba::rgb(0, 0, 255);
const WHITE: Rgba = Rgba::rgb(255, 255, 255);
const CLEAR: Rgba = Rgba::new(0, 0, 0, 0);
const STRAIGHT: Patch = Patch {
    width: 40.0,
    height: 9.0,
    shape: LegendPatchShape::Rectangle,
    line: LegendLinePatch::Straight,
    scaling: rustgis_map::layout::LegendScaling::USUAL,
    paper: WHITE,
};
const ZIGZAG: Patch = Patch { line: LegendLinePatch::Zigzag, ..STRAIGHT };
const BOX: LegendPatch = LegendPatch { fill: None, outline: None, width: None, shape: Some(PatchForm::Box) };

/// A line layer in one blue line `width` points wide, stacked `strokes` over it.
fn blue_line(width: f32, strokes: &[LineStroke]) -> Map {
    let s = rustgis_map::Symbol { stroke: BLUE, stroke_width: width, ..rustgis_map::Symbol::default_for(GeometryType::Polyline, 0) };
    shape_legend_map(GeometryType::Polyline, |l| {
        l.renderer = rustgis_map::Renderer::Single(s);
        l.line_strokes = strokes.to_vec();
    })
}

/// The legend of `map` at 4 pixels a point on white, its layer patched by `patch`, its patches 40
/// by 9 points: its row is 60 pixels tall from the top, its patch's column 160 wide.
fn drawn(map: &Map, look: Patch, patch: Option<LegendPatch>) -> Pixmap {
    let mut patches = LegendPatches::default();
    patches.by_layer.extend(patch.map(|p| ("shapes".to_string(), LayerPatches::Layer(p))));
    let mut pm = Pixmap::new(400, 200).unwrap();
    pm.fill(tiny_skia::Color::WHITE);
    let opts = LegendOptions { patches: &patches, patch: look, ..opts(false) };
    crate::canvas::with_canvas(&mut pm, |c| legend(c, Rect::from_xywh(0.0, 0.0, 400.0, 200.0).unwrap(), map, ("", 1), None, opts, 4.0));
    pm
}

/// `width` alone.
fn wide(width: f64) -> Option<LegendPatch> {
    Some(LegendPatch { width: Some(width), ..Default::default() })
}

fn offset(offset: f32, st: LineStroke) -> LineStroke {
    LineStroke { offset, ..st }
}

fn dashed(steps: &[f32], st: LineStroke) -> LineStroke {
    LineStroke { dash: rustgis_map::symbology::Dash::new(steps), ..st }
}

fn marked(mark: LineMark, size: f32, st: LineStroke) -> LineStroke {
    LineStroke { markers: Some(LineMarkers { mark, size, interval: 10.0, ..Default::default() }), ..st }
}

/// The rows, and the columns, of pixels with ink near `c`, as runs from their first to their last.
fn runs(pm: &Pixmap, c: Rgba) -> (Vec<(u32, u32)>, Vec<(u32, u32)>) {
    let of = |on: &dyn Fn(u32) -> bool| {
        let mut runs: Vec<(u32, u32)> = Vec::new();
        for i in (0..160).filter(|&i| on(i)) {
            match runs.last_mut() {
                Some(run) if run.1 + 1 == i => run.1 = i,
                _ => runs.push((i, i)),
            }
        }
        runs
    };
    (of(&|y| inked(pm, 0..160, y..y + 1, c) > 0), of(&|x| inked(pm, x..x + 1, 0..60, c) > 0))
}

#[test]
fn a_straight_line_row_is_across_the_patch_at_its_middle_with_its_strokes() {
    let map = blue_line(2.0, &[]);
    // 2 points wide (8 px) at the middle of the row, as wide as the patch.
    assert_eq!(runs(&drawn(&map, STRAIGHT, None), BLUE), (vec![(26, 33)], vec![(0, 159)]));
    // The zigzag, the default, bends over most of the patch's 36 pixels.
    let (rows, _) = runs(&drawn(&map, ZIGZAG, None), BLUE);
    assert!(rows.len() == 1 && rows[0].1 - rows[0].0 > 20, "{rows:?}");
    // Two lines a point (4 px) wide, 3 points to either side of the middle (30).
    let beside = [-3.0, 3.0].map(|by| offset(by, plain_stroke(RED, 1.0)));
    assert_eq!(runs(&drawn(&blue_line(2.0, &beside), STRAIGHT, None), RED), (vec![(16, 19), (40, 43)], vec![(0, 159)]));
    // Dashes of 8 points and gaps of 4, from the left: 32 pixels every 48, all the same, and round
    // ends half the line's width (4 pixels) past each; the casing under them is whole.
    let pm = drawn(&blue_line(2.0, &[plain_stroke(BLUE, 4.0), dashed(&[8.0, 4.0], plain_stroke(RED, 2.0))]), STRAIGHT, None);
    assert_eq!(runs(&pm, RED), (vec![(26, 33)], vec![(0, 35), (44, 83), (92, 131), (140, 159)]));
    assert_eq!(runs(&pm, BLUE), (vec![(22, 37)], vec![(0, 159)]));
    // Marks at its vertices alone show on it as on a zigzag.
    let mut mark = marked(LineMark::Marker(rustgis_map::Marker::Square), 4.0, plain_stroke(RED, 0.0));
    mark.markers.as_mut().unwrap().at = rustgis_map::Placements::VERTICES;
    let marks = [STRAIGHT, ZIGZAG].map(|look| runs(&drawn(&blue_line(2.0, &[mark]), look, None), RED).1.len());
    assert_eq!(marks, [3, 3]);
}

#[test]
fn a_patch_drawn_as_a_line_is_straight_too_and_boxes_and_areas_do_not_change() {
    let red = LegendPatch { outline: Some(RED), ..Default::default() };
    let area = shape_legend_map(GeometryType::Polygon, |_| {});
    for map in [&area, &blue_line(2.0, &[plain_stroke(BLUE, 2.0)])] {
        let line = Some(LegendPatch { shape: Some(PatchForm::Line), ..red });
        let (rows, columns) = runs(&drawn(map, STRAIGHT, line), RED);
        assert!(rows.len() == 1 && rows[0].1 - rows[0].0 < 10 && columns == [(0, 159)], "{rows:?} {columns:?}");
        let boxed = Some(LegendPatch { outline: Some(RED), ..BOX });
        assert!(drawn(map, STRAIGHT, boxed).data() == drawn(map, ZIGZAG, boxed).data(), "a box");
    }
    assert!(drawn(&area, STRAIGHT, None).data() == drawn(&area, ZIGZAG, None).data(), "an area");
}

/// With a drop shadow, a row is drawn in a picture of its own: straight there too, its row still
/// cutting what reaches past it.
#[test]
fn a_straight_line_row_drawn_in_a_picture_stays_in_its_row() {
    let green = Rgba::rgb(0, 160, 0);
    let mut map = blue_line(2.0, &[plain_stroke(RED, 2.0)]);
    map.layers[0].shadow = Some(rustgis_map::effects::DropShadow { dx: 0.0, dy: 4.0, blur: 0.0, color: green, opacity: 1.0 });
    let pm = drawn(&map, STRAIGHT, None);
    assert_eq!((runs(&pm, RED), runs(&pm, green).0), ((vec![(26, 33)], vec![(0, 159)]), vec![(42, 49)]));
    // 20 points wide in a row of 15: cut at the row, 60 pixels tall.
    assert_eq!(runs(&drawn(&blue_line(2.0, &[plain_stroke(RED, 20.0)]), STRAIGHT, None), RED).0, [(0, 59)]);
}

/// A patch's width draws a dashed line larger as a whole, so its round ends don't close its gaps; a
/// width of 0, a hairline, keeps its dashes too.
#[test]
fn a_patchs_width_keeps_a_dashed_lines_gaps() {
    let map = blue_line(2.0, &[dashed(&[4.0, 3.0], plain_stroke(RED, 2.0))]);
    let row = |width| runs(&drawn(&map, STRAIGHT, wide(width)), RED);
    // Dashes of 6 points and gaps of 4.5, a round end 1.5 points past each: 1.5 (6 pixels) left.
    assert_eq!(row(3.0), (vec![(24, 35)], vec![(0, 29), (36, 71), (78, 113), (120, 155)]));
    // Smaller, 2 and 1.5, with ends of half a point: half a point (2 pixels) left.
    assert_eq!(row(1.0).1.len(), 12);
    // Half a pixel wide over the two rows at its middle: where it is whole, a quarter red.
    let whole = |map: &Map| {
        let pm = drawn(map, STRAIGHT, wide(0.0));
        (8..152).filter(|&x| pm.pixel(x, 30).unwrap().green() < 200).count()
    };
    let hairline = (whole(&blue_line(2.0, &[plain_stroke(RED, 2.0)])), whole(&map));
    assert!(hairline.0 == 144 && (48..120).contains(&hairline.1), "{hairline:?}");
}

/// Of a line next to no width too: its dashes and offsets grow as many times as it does.
#[test]
fn a_patchs_width_keeps_the_gaps_of_a_line_of_next_to_no_width() {
    let line = |w: f32| dashed(&[1.5 * w, 2.0 * w], plain_stroke(RED, w));
    let rails = |w: f32| [-1.5, 1.5].map(|by| offset(by * w, plain_stroke(RED, w)));
    let row = |strokes: &[LineStroke], width| runs(&drawn(&blue_line(2.0, strokes), STRAIGHT, wide(width)), RED);
    // Dashes of 4.5 points and gaps of 6, a round end 1.5 points past each; rails 6 points apart.
    let gaps = (vec![(24, 35)], vec![(0, 23), (36, 65), (78, 107), (120, 149)]);
    let thin = [2.0, 0.001, 1e-5].map(|w| (row(&[line(w)], 3.0), row(&rails(w), 2.0).0));
    assert_eq!(thin, [(); 3].map(|()| (gaps.clone(), vec![(14, 21), (38, 45)])));
}

/// The strokes beside one another move apart as they grow, as far as the row's top and bottom:
/// neither a tall stroke that isn't beside another nor one the map doesn't draw holds them.
#[test]
fn a_patchs_width_moves_strokes_apart_within_the_row() {
    let rails = |by: f32, more: &[LineStroke]| {
        let rails = [-by, by].map(|by| offset(by, plain_stroke(RED, 1.0)));
        blue_line(2.0, &[more, &rails].concat())
    };
    let rows = |map: &Map, width| runs(&drawn(map, STRAIGHT, wide(width)), RED).0;
    // Each 2 points (8 pixels) wide, 2 points off the middle at 30: 2 points between them.
    assert_eq!(rows(&rails(1.0, &[]), 2.0), [(18, 25), (34, 41)]);
    // Three times as far would be out of the row, 60 pixels tall: they stop at its edges, whole.
    assert_eq!(rows(&rails(3.0, &[]), 3.0), [(0, 11), (48, 59)]);
    // One the layer itself draws past its row is no further in or out for it.
    assert_eq!(rows(&rails(7.0, &[]), 2.0), [(0, 5), (54, 59)]);
    // Two rails with ties as tall as the row, a halo taller than it, and a clear stroke far off the middle.
    let ties = rails(1.5, &[marked(LineMark::Hash, 14.0, plain_stroke(BLUE, 0.5))]);
    let halo = rails(1.5, &[plain_stroke(WHITE, 5.5)]);
    let undrawn = rails(1.5, &[offset(9.0, plain_stroke(CLEAR, 1.0))]);
    let apart = [(6, 17), (42, 53)];
    assert_eq!([rows(&ties, 3.0), rows(&halo, 16.5), rows(&undrawn, 3.0)], [apart; 3]);
    // The ties are as tall and as thin as before.
    let (tall, thin) = runs(&drawn(&ties, STRAIGHT, wide(3.0)), BLUE);
    assert!(tall == [(2, 5), (18, 41), (54, 57)] && thin.iter().all(|r| r.1 - r.0 < 3), "{tall:?} {thin:?}");
}

/// A line drawn as a box has the strokes the map draws as lines on the box's edge, in each shape of
/// patch, without their offsets and without marks and arrows.
#[test]
fn a_line_drawn_as_a_box_has_its_lines_on_the_boxs_edge() {
    let green = Rgba::rgb(0, 160, 0);
    let dash = dashed(&[8.0, 6.0], plain_stroke(RED, 2.0));
    let lines = [plain_stroke(green, 4.0), dash, plain_stroke(BLUE, 0.5)];
    let mut vertices = marked(LineMark::Hash, 6.0, plain_stroke(BLUE, 1.0));
    vertices.markers.as_mut().unwrap().at = rustgis_map::Placements::VERTICES;
    let arrow = LineStroke { arrow: Some(Default::default()), ..plain_stroke(BLUE, 1.0) };
    let undrawn = offset(9.0, plain_stroke(CLEAR, 8.0));
    let beside = [lines[0], offset(-1.5, lines[1]), offset(8.0, lines[2])];
    let more = [
        ("marks", [&[vertices], &lines[..]].concat()),
        ("an arrow", [&lines[..], &[arrow]].concat()),
        ("offsets", [&beside[..], &[undrawn]].concat()),
    ];
    let mut changed = Vec::new();
    for shape in LegendPatchShape::ALL {
        for patch in [BOX, LegendPatch { width: Some(6.0), ..BOX }, LegendPatch { fill: Some(RED), ..BOX }] {
            let boxed = |strokes: &[LineStroke]| drawn(&blue_line(2.0, strokes), Patch { shape, ..ZIGZAG }, Some(patch));
            let plain = boxed(&lines);
            changed.extend(more.iter().filter(|(_, all)| boxed(all).data() != plain.data()).map(|(what, _)| (*what, shape)));
        }
    }
    assert_eq!(changed, [], "a box draws only its line's strokes, on its edge");
    // A white halo doesn't hide the line over it: 8 pixels wide on the edge of the patch, 36 tall in
    // the row's 60, and nothing of the symbol's colour. Dashed, it has gaps along its top.
    let boxed = |strokes: &[LineStroke]| drawn(&blue_line(2.0, strokes), ZIGZAG, Some(BOX));
    let edge = (vec![(8, 51)], vec![(0, 159)]);
    let pm = boxed(&[plain_stroke(WHITE, 4.0), plain_stroke(RED, 2.0)]);
    assert_eq!((runs(&pm, RED), runs(&pm, BLUE).0, inked(&pm, 8..152, 20..40, WHITE)), (edge.clone(), vec![], 144 * 20));
    let pm = boxed(&[dash]);
    let along: Vec<bool> = (0..160).map(|x| inked(&pm, x..x + 1, 12..13, RED) == 1).collect();
    assert!(along.windows(2).filter(|w| w[0] != w[1]).count() >= 4, "{along:?}");
    // Of hollow marks alone, one solid outline in their outline's colour, as wide as the symbol's.
    let mut hollow = marked(LineMark::Marker(rustgis_map::Marker::Circle), 6.0, plain_stroke(CLEAR, 1.0));
    hollow.markers.as_mut().unwrap().outline = Some(RED);
    let pm = boxed(&[hollow]);
    assert_eq!((runs(&pm, RED), runs(&pm, BLUE).0), (edge, vec![]));
}

/// Of marks alone, a box is in the colour of the one the map draws last, by its level with symbol
/// levels on, which is the one the Format pane's button shows.
#[test]
fn a_box_of_marks_alone_has_the_colour_of_the_top_level() {
    let green = Rgba::rgb(0, 160, 0);
    let mark = |c, level| LineStroke { level: Some(level), ..marked(LineMark::Hash, 6.0, plain_stroke(c, 1.0)) };
    let mut map = blue_line(2.0, &[mark(RED, 5), mark(green, 0)]);
    let shown = [true, false].map(|levels| {
        map.layers[0].stroke_levels = levels;
        let pm = drawn(&map, ZIGZAG, Some(BOX));
        ([RED, green].map(|c| !runs(&pm, c).0.is_empty()), layer_row_symbol(&map.layers[0]).stroke)
    });
    assert_eq!(shown, [([true, false], RED), ([false, true], green)]);
}

/// A stroke of no width, which the map doesn't draw, isn't drawn in the legend either, even one like
/// its symbol; a patch's width goes to the marks beside it.
#[test]
fn a_stroke_of_no_width_stays_undrawn() {
    let ties = marked(LineMark::Hash, 8.0, plain_stroke(BLUE, 0.5));
    let pm = drawn(&blue_line(2.0, &[plain_stroke(RED, 0.0), ties]), STRAIGHT, wide(2.0));
    assert_eq!(runs(&pm, RED).0, []);
    let inner: Vec<u32> = runs(&pm, BLUE).1.iter().filter(|r| r.0 > 0 && r.1 < 159).map(|r| r.1 - r.0 + 1).collect();
    assert!(!inner.is_empty() && inner.iter().all(|w| *w == 8), "{inner:?}");
    let map = blue_line(0.0, &[plain_stroke(BLUE, 0.0)]);
    for patch in [LegendPatch { fill: Some(WHITE), ..Default::default() }, wide(3.0).unwrap(), BOX, LegendPatch { width: Some(3.0), ..BOX }]
    {
        assert_eq!(runs(&drawn(&map, STRAIGHT, Some(patch)), BLUE).0, [], "{patch:?}");
    }
}

/// A stroke that fades along its line fades across its row's line, drawn as the map draws it, and
/// along the edge of its box from the top left corner round (#2524); its patch's own outline
/// colour is that alone.
#[test]
fn a_line_gradient_fades_in_its_legend_row() {
    let gradient = Some(rustgis_map::LineGradient { from: RED, to: BLUE });
    let map = blue_line(1.0, &[LineStroke { width: Some(2.0), gradient, ..LineStroke::default() }]);
    // How far from red to blue a pixel is, 0 to 1.
    let along = |pm: &Pixmap, x: u32, y: u32| {
        let p = pm.pixel(x, y).unwrap();
        assert!(p.green() < 8, "({x}, {y}) is off the line: {p:?}");
        f32::from(p.blue()) / (f32::from(p.red()) + f32::from(p.blue()))
    };
    let row = drawn(&map, STRAIGHT, None);
    for x in [10, 40, 80, 120, 150] {
        let (got, want) = (along(&row, x, 30), x as f32 / 160.0);
        assert!((got - want).abs() < 0.02, "{x}: {got}, not {want}");
    }
    let edge = drawn(&map, STRAIGHT, Some(BOX));
    // 160 by 36 pixels, the row's middle at 30: along the top, then back along the bottom.
    for (x, y, d) in [(80, 12, 80.0), (80, 48, 160.0 + 36.0 + 80.0)] {
        let (got, want) = (along(&edge, x, y), d / (2.0 * (160.0 + 36.0)));
        assert!((got - want).abs() < 0.02, "({x}, {y}): {got}, not {want}");
    }
    let green = Rgba::rgb(0, 160, 0);
    let own = drawn(&map, STRAIGHT, Some(LegendPatch { outline: Some(green), ..Default::default() }));
    let p = own.pixel(40, 30).unwrap();
    assert_eq!((p.red(), p.green(), p.blue()), (0, 160, 0));
}
