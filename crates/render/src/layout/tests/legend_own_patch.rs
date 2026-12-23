//! A legend's own patch for a layer or class (#3735): drawn in place of the symbol's colours, width
//! and form, while the layer keeps its symbol.

use super::*;
use rustgis_map::layout::{LayerPatches, LegendPatch, LegendPatches, PatchForm};

/// A polygon layer called "shapes" in one white symbol with a white outline, invisible on paper.
fn white_area() -> Map {
    let white = Rgba::rgb(255, 255, 255);
    let s =
        rustgis_map::Symbol { fill: white, stroke: white, stroke_width: 1.0, ..rustgis_map::Symbol::default_for(GeometryType::Polygon, 0) };
    shape_legend_map(GeometryType::Polygon, |l| l.renderer = rustgis_map::Renderer::Single(s))
}

/// A line layer called "shapes" in one red line two points wide.
fn red_line() -> Map {
    let s = rustgis_map::Symbol {
        stroke: Rgba::rgb(255, 0, 0),
        stroke_width: 2.0,
        ..rustgis_map::Symbol::default_for(GeometryType::Polyline, 0)
    };
    shape_legend_map(GeometryType::Polyline, |l| l.renderer = rustgis_map::Renderer::Single(s))
}

/// `patch` for every row of the layer `layer`.
fn layer_patch(layer: &str, patch: LegendPatch) -> LegendPatches {
    let mut p = LegendPatches::default();
    p.by_layer.insert(layer.into(), LayerPatches::Layer(patch));
    p
}

/// The legend of `map` with `patches` in a 300 × 300 box at 4 pixels a point, drawn on white, and the
/// box (left, top, right, bottom) of its patch column's first row.
fn drawn(map: &Map, patches: &LegendPatches) -> Pixmap {
    let mut pm = Pixmap::new(1200, 1200).unwrap();
    pm.fill(tiny_skia::Color::WHITE);
    let opts = LegendOptions { patches, ..opts(false) };
    crate::canvas::with_canvas(&mut pm, |c| legend(c, Rect::from_xywh(0.0, 0.0, 1200.0, 1200.0).unwrap(), map, ("", 1), None, opts, 4.0));
    pm
}

/// The box (left, top, right, bottom) of the pixels near `c`, if any.
fn found(pm: &Pixmap, c: Rgba) -> Option<(u32, u32, u32, u32)> {
    let mut b = (u32::MAX, u32::MAX, 0, 0);
    for y in 0..pm.height() {
        for x in 0..pm.width() {
            if inked(pm, x..x + 1, y..y + 1, c) == 1 {
                b = (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y));
            }
        }
    }
    (b.0 <= b.2).then_some(b)
}

#[test]
fn a_white_area_gets_a_box_of_its_own_with_a_white_outline() {
    let map = white_area();
    // Not grey, which the label's anti-aliased text has too.
    let grey = Rgba::rgb(0x8C, 0x3C, 0xC8);
    // Without a patch, nothing of it shows on the paper.
    assert_eq!(found(&drawn(&map, &LegendPatches::NONE), grey), None);
    let patch = LegendPatch { fill: Some(grey), outline: Some(Rgba::rgb(255, 255, 255)), width: Some(2.0), shape: None };
    let pm = drawn(&map, &layer_patch("SHAPES", patch));
    let (l, t, r, b) = found(&pm, grey).expect("a filled patch");
    // Filled at its centre, the white outline 2 points (8 px) wide round it.
    assert_eq!(inked(&pm, (l + r) / 2..(l + r) / 2 + 1, (t + b) / 2..(t + b) / 2 + 1, grey), 1);
    assert!(r - l > 30 && b - t > 10, "{l} {t} {r} {b}");
    // The map keeps its symbol.
    assert!(matches!(map.layers[0].renderer, rustgis_map::Renderer::Single(s) if s.fill == Rgba::rgb(255, 255, 255)));
}

#[test]
fn a_patch_left_empty_keeps_the_symbol_and_another_layers_patch_is_not_drawn() {
    let map = red_line();
    let red = Rgba::rgb(255, 0, 0);
    let plain = drawn(&map, &LegendPatches::NONE);
    assert!(found(&plain, red).is_some());
    let blue = Rgba::rgb(0, 0, 255);
    let other = drawn(&map, &layer_patch("other", LegendPatch { outline: Some(blue), ..Default::default() }));
    assert_eq!(found(&other, blue), None);
    // An outline in place of the line's colour, the width the line's.
    let own = drawn(&map, &layer_patch("shapes", LegendPatch { outline: Some(blue), ..Default::default() }));
    assert_eq!(found(&own, red), None);
    let (pl, pt, pr, pb) = found(&plain, red).unwrap();
    assert_eq!(found(&own, blue), Some((pl, pt, pr, pb)));
}

#[test]
fn a_line_drawn_as_a_box_is_clear_inside_and_an_area_drawn_as_a_line_is_a_zigzag() {
    let red = Rgba::rgb(255, 0, 0);
    let pm = drawn(&red_line(), &layer_patch("shapes", LegendPatch { shape: Some(PatchForm::Box), ..Default::default() }));
    let (l, t, r, b) = found(&pm, red).expect("a red box");
    // Its outline at its corners, white in its middle.
    assert_eq!(inked(&pm, l..l + 2, t..t + 2, red), 4);
    assert_eq!(inked(&pm, r - 1..r + 1, b - 1..b + 1, red), 4);
    assert_eq!(inked(&pm, (l + r) / 2..(l + r) / 2 + 1, (t + b) / 2..(t + b) / 2 + 1, red), 0);
    // A fill given fills it.
    let green = Rgba::rgb(0, 160, 0);
    let filled =
        drawn(&red_line(), &layer_patch("shapes", LegendPatch { shape: Some(PatchForm::Box), fill: Some(green), ..Default::default() }));
    assert!(found(&filled, green).is_some());
    // An area as a line: its outline's colour along a zigzag, none at the box's corners.
    let blue = Rgba::rgb(0, 0, 255);
    let line = drawn(
        &white_area(),
        &layer_patch("shapes", LegendPatch { shape: Some(PatchForm::Line), outline: Some(blue), ..Default::default() }),
    );
    let (l, t, r, b) = found(&line, blue).expect("a blue zigzag");
    assert_eq!(inked(&line, r - 1..r + 1, t..t + 2, blue), 0, "{l} {t} {r} {b}");
}

#[test]
fn a_class_patch_goes_to_its_row_alone_by_the_layers_label() {
    let map = rows_map(5);
    let mut patches = LegendPatches::default();
    let patch = LegendPatch { fill: Some(Rgba::rgb(1, 2, 3)), width: Some(3.0), ..Default::default() };
    patches.by_layer.insert("pts".into(), LayerPatches::Classes([("c1".to_string(), patch)].into()));
    // Renamed by the legend: matched by the layer's label still.
    let mut own = rustgis_map::layout::ClassLabels::default();
    own.by_layer.insert("pts".into(), [("c1".into(), "Second".into())].into());
    let rows = legend_rows(&map, None, &LegendOptions { patches: &patches, class_labels: &own, ..opts(true) });
    let given: Vec<(String, Option<LegendPatch>)> =
        rows.iter().filter_map(|r| if let LegendRow::Class(_, e, own) = r { Some((e.label.clone(), own.patch)) } else { None }).collect();
    assert_eq!(given, [("c0".to_string(), None), ("Second".to_string(), Some(patch)), ("c2".to_string(), None), ("c99".to_string(), None)]);
    // A point row's patch draws its marker plain in its colours: as wide as its outline makes it.
    let side = |p: &LegendPatches| {
        legend_rows(&map, None, &LegendOptions { patches: p, ..opts(true) })
            .iter()
            .find(|r| matches!(r, LegendRow::Class(_, e, _) if e.label == "c1"))
            .map(|r| r.symbol_side(1e6))
            .unwrap()
    };
    assert!(side(&patches) > side(&LegendPatches::NONE), "{} and {}", side(&patches), side(&LegendPatches::NONE));
}
