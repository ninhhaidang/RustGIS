//! A map frame shaped by a layer's polygons (#3457): cut to them as they lie on it, its border
//! along them, and drawn as its rectangle, with the reason said, when they can't shape it.

use super::*;
use rustgis_data::loss::LossCode;
use rustgis_data::{Dataset, Field, FieldType, Geometry, Value};
use rustgis_map::layout::{FRAME_BORDER_COLOR, INDICATOR_COLOR, INDICATOR_WIDTH};
use std::borrow::Cow;

/// The page under the frame: red everywhere.
const RED: Rgba = Rgba::rgb(0xFF, 0x00, 0x00);
/// The polygons' fill.
const GREEN: Rgba = Rgba::rgb(0x20, 0x90, 0x30);
/// A degree at the equator on a frame at [`SCALE`], in mm: about 20.
const SCALE: f64 = 5.5e6;

/// A square of `r` degrees each way round `(x, y)`, anticlockwise, closed.
fn square((x, y): (f64, f64), r: f64) -> Vec<Coord> {
    vec![Coord::new(x - r, y - r), Coord::new(x + r, y - r), Coord::new(x + r, y + r), Coord::new(x - r, y + r), Coord::new(x - r, y - r)]
}

/// A map with the polygon layer "Area" (each polygon a feature, numbered from 1 in `n`) and the
/// point layer "Points".
fn area_map(polygons: Vec<Vec<Vec<Coord>>>) -> Map {
    let mut ds = Dataset::new("Area", GeometryType::Polygon, vec![Field::new("n", FieldType::Integer)]);
    for (i, p) in polygons.into_iter().enumerate() {
        ds.push(Some(Geometry::Polygon(vec![p])), vec![Value::Int(i as i64 + 1)]);
    }
    let mut area = rustgis_map::Layer::new(1, ds);
    area.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol {
        fill: GREEN,
        stroke: GREEN,
        ..rustgis_map::Symbol::default_for(GeometryType::Polygon, 1)
    });
    let mut pts = Dataset::new("Points", GeometryType::Point, Vec::new());
    pts.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), Vec::new());
    let mut map = Map::new("m");
    map.add_layer(area);
    map.add_layer(rustgis_map::Layer::new(2, pts));
    map
}

/// A 100 mm page, red all over, with a frame of `map` 80 mm wide 10 mm in, centred on `center` at
/// [`SCALE`], of `shape` and `border`, drawn at a pixel a point.
fn page(map: Map, center: Coord, shape: FrameShape, border: (Rgba, f64)) -> Pixmap {
    page_of(map, center, shape, border, 80.0)
}

/// [`page`]'s, with a frame `height` mm high.
fn page_of(map: Map, center: Coord, shape: FrameShape, border: (Rgba, f64), height: f64) -> Pixmap {
    let l = frame_layout(center, shape, border, height);
    render(&l, &mut [map], 96.0, &PageInfo::default()).unwrap()
}

/// [`page_of`]'s layout.
fn frame_layout(center: Coord, shape: FrameShape, (border_color, border_width): (Rgba, f64), height: f64) -> Layout {
    let mut l = Layout::new("Layout", 100.0, 100.0);
    let paper = ElementKind::Rectangle { fill: RED, outline: Rgba::new(0, 0, 0, 0), width: 0.0, radius: 0.0, dash: None };
    l.add("Paper", (0.0, 0.0, 100.0, 100.0), paper);
    let frame = ElementKind::MapFrame {
        map: "m".into(),
        center,
        scale: SCALE,
        shape,
        grid: None,
        grids: Vec::new(),
        sections: Vec::new(),
        extent_of: None,
        extent_color: INDICATOR_COLOR,
        extent_width: INDICATOR_WIDTH,
        extent_fill: None,
        more_extents: Vec::new(),
        extent_numbers: false,
        hide_graticule: false,
        theme: None,
        border_color,
        border_width,
        bearing: 0.0,
        pitch: 0.0,
    };
    l.add("Massif", (10.0, 10.0, 80.0, height), frame);
    l
}

/// Whether the page is red at `(x, y)` mm: no map there.
fn red_at(pm: &Pixmap, (x, y): (f64, f64)) -> bool {
    let (r, g, b) = rgb(pm, (x * PT_PER_MM) as u32, (y * PT_PER_MM) as u32);
    r > 200 && g < 60 && b < 60
}

fn shaped(filter: Option<&str>) -> FrameShape {
    FrameShape::Layer { layer: "Area".into(), filter: filter.map(str::to_string), buffer: 0.0, selected_only: false }
}

/// Shaped by all of "Area", grown by `buffer` mm.
fn buffered(buffer: f64) -> FrameShape {
    FrameShape::Layer { layer: "Area".into(), filter: None, buffer, selected_only: false }
}

const NO_BORDER: (Rgba, f64) = (FRAME_BORDER_COLOR, 0.0);

#[test]
fn a_frame_shaped_by_a_layer_shows_its_map_inside_the_polygons_and_the_page_outside() {
    let one = || area_map(vec![vec![square((0.0, 0.0), 1.0)]]);
    let centre = Coord::new(0.0, 0.0);
    // A rectangle frame covers its whole box.
    let boxed = page(one(), centre, FrameShape::Rectangle, NO_BORDER);
    assert!(!red_at(&boxed, (15.0, 15.0)) && !red_at(&boxed, (50.0, 50.0)));
    // Shaped by the square (some 40 mm across, from 30 to 70 mm), only the square shows the map.
    crate::approximations::take();
    let cut = page(one(), centre, shaped(None), NO_BORDER);
    assert!(!red_at(&cut, (50.0, 50.0)) && !red_at(&cut, (35.0, 65.0)), "the map inside the square");
    assert!(red_at(&cut, (15.0, 15.0)) && red_at(&cut, (20.0, 50.0)) && red_at(&cut, (80.0, 50.0)), "the page outside it");
    assert!(red_at(&cut, (5.0, 5.0)), "and outside the frame");
    assert!(crate::approximations::take().is_empty(), "shaped, nothing is said");
    // North is up: a square north of the centre (from 0.1° to 0.9°, some 32 to 48 mm down) shows
    // the map above the middle, and the page below it.
    let north = page(area_map(vec![vec![square((0.0, 0.5), 0.4)]]), centre, shaped(None), NO_BORDER);
    assert!(!red_at(&north, (50.0, 40.0)) && red_at(&north, (50.0, 60.0)), "the square north of the centre");
    // It follows the map: centred 0.75° east, the square is some 15 mm further left.
    let panned = page(one(), Coord::new(0.75, 0.0), shaped(None), NO_BORDER);
    assert!(red_at(&panned, (62.0, 50.0)) && !red_at(&panned, (20.0, 50.0)));
}

/// A buffer grows the polygons by its millimetres on the page, with round corners, or shrinks them
/// when it is negative; the frame's border follows the line it gives.
#[test]
fn a_frame_shaped_by_a_layer_is_grown_or_shrunk_by_its_buffer() {
    let one = || area_map(vec![vec![square((0.0, 0.0), 1.0)]]);
    let centre = Coord::new(0.0, 0.0);
    // The square runs from 30 to 70 mm; grown by 4 mm, from 26 to 74.
    let none = page(one(), centre, shaped(None), NO_BORDER);
    assert!(red_at(&none, (27.0, 50.0)), "unbuffered, 3 mm left of the square is the page");
    let grown = page(one(), centre, buffered(4.0), NO_BORDER);
    assert!(!red_at(&grown, (27.0, 50.0)) && !red_at(&grown, (50.0, 73.0)), "3 mm out is the map");
    assert!(red_at(&grown, (24.0, 50.0)) && red_at(&grown, (50.0, 76.0)), "6 mm out is the page");
    // Off the corner at (30, 30), 3.5 mm away is in, and 5 mm away is out: the corner is round.
    assert!(!red_at(&grown, (27.5, 27.5)) && red_at(&grown, (26.5, 26.5)));
    // Shrunk by 4 mm, from 34 to 66.
    let shrunk = page(one(), centre, buffered(-4.0), NO_BORDER);
    assert!(red_at(&shrunk, (32.0, 50.0)) && red_at(&shrunk, (50.0, 68.0)), "2 mm in is the page");
    assert!(!red_at(&shrunk, (36.0, 50.0)) && !red_at(&shrunk, (50.0, 50.0)), "6 mm in is the map");
    // The border is drawn along the grown square, not along the square.
    let blue = Rgba::rgb(0x1F, 0x4E, 0x9A);
    let pm = page(one(), centre, buffered(4.0), (blue, 3.0));
    let bluish = |(x, y): (f64, f64)| {
        let (r, _, b) = rgb(&pm, (x * PT_PER_MM) as u32, (y * PT_PER_MM) as u32);
        i32::from(b) - i32::from(r) > 30
    };
    assert!(bluish((26.0, 50.0)) && !bluish((30.0, 50.0)));
}

/// `n` × `n` squares that don't touch, over the 80 mm frame.
fn tiles(n: usize) -> Map {
    let step = 4.0 / n as f64;
    let at = |i: usize| (i as f64 + 0.5) * step - 2.0;
    area_map((0..n * n).map(|i| vec![square((at(i % n), at(i / n)), step / 3.0)]).collect())
}

/// Two neighbours whose shared border is finer than the outline's spacing, so each keeps other
/// corners of it once thinned, are shrunk as one: no strip of page opens along the border. A hole
/// a millimetre across stays one.
#[test]
fn an_inward_buffer_opens_no_strip_between_neighbours() {
    // From 1° south to 1° north in 6,000 steps, a jagged line near the middle of the frame.
    let border: Vec<Coord> =
        (0..=6000u32).map(|i| Coord::new(f64::from(i * 7919 % 101) / 101.0 * 0.002, f64::from(i) / 3000.0 - 1.0)).collect();
    let mut west = vec![Coord::new(-1.5, -1.0)];
    west.extend(&border);
    west.extend([Coord::new(-1.5, 1.0), Coord::new(-1.5, -1.0)]);
    let mut east = vec![Coord::new(1.5, -1.0), Coord::new(1.5, 1.0)];
    east.extend(border.iter().rev());
    east.push(Coord::new(1.5, -1.0));
    let map = area_map(vec![vec![west, square((-0.75, 0.0), 0.025)], vec![east]]);
    let pm = page(map, Coord::new(0.0, 0.0), buffered(-2.0), NO_BORDER);
    let strip: Vec<u32> = (33..=67).filter(|&y| (-2..=2).any(|x| red_at(&pm, (50.0 + f64::from(x) * 0.5, f64::from(y))))).collect();
    assert!(strip.is_empty(), "the page shows along the border at {strip:?} mm down");
    assert!(red_at(&pm, (35.0, 50.0)) && red_at(&pm, (33.0, 50.0)), "the hole, 2 mm wider all round");
    assert!(red_at(&pm, (50.0, 31.0)) && red_at(&pm, (21.0, 50.0)), "and the outside is 2 mm in");
}

/// Two neighbours reaching 60° each way, far past a frame 4° across: their outline, as a block's, is
/// thinned to 1.2 mm on this page, each side of their shared border (waves 2 mm long) on its own,
/// which left gaps an inward buffer opened. Thinned at the frame's own scale, no strip of page
/// opens; and a polygon of the same layer 0.5 mm wide, lost at that spacing, is drawn.
#[test]
fn polygons_reaching_far_past_the_frame_are_thinned_at_its_scale() {
    let border: Vec<Coord> = (0..=8000u32)
        .map(|i| f64::from(i) * 0.005)
        .map(|up| Coord::new(0.03 * (up * 10.0 * std::f64::consts::TAU).sin(), up - 20.0))
        .collect();
    let mut west = vec![Coord::new(-60.0, -20.0)];
    west.extend(&border);
    west.extend([Coord::new(-60.0, 20.0), Coord::new(-60.0, -20.0)]);
    let mut east = vec![Coord::new(60.0, -20.0), Coord::new(60.0, 20.0)];
    east.extend(border.iter().rev());
    east.push(Coord::new(60.0, -20.0));
    crate::approximations::take();
    let pm = page(area_map(vec![vec![west], vec![east]]), Coord::new(0.0, 0.0), buffered(-2.0), NO_BORDER);
    let strip: Vec<u32> = (12..=88).filter(|&y| (-4..=4).any(|x| red_at(&pm, (50.0 + f64::from(x) * 0.5, f64::from(y))))).collect();
    assert!(strip.is_empty(), "the page shows along the border at {strip:?} mm down");
    assert!(crate::approximations::take().is_empty(), "nothing is lost");
    let sliver = [(0.0, -1.0), (0.025, -1.0), (0.025, 1.0), (0.0, 1.0), (0.0, -1.0)].map(|(x, y)| Coord::new(x, y)).to_vec();
    let wide = area_map(vec![vec![square((-30.0, 0.0), 10.0)], vec![square((30.0, 0.0), 10.0)], vec![sliver]]);
    let pm = page(wide, Coord::new(0.0, 0.0), buffered(1.0), NO_BORDER);
    assert!(crate::approximations::take().is_empty(), "nor here");
    assert!(!red_at(&pm, (50.2, 50.0)) && !red_at(&pm, (49.5, 35.0)), "the sliver, a millimetre wider all round");
    assert!(red_at(&pm, (47.0, 50.0)) && red_at(&pm, (53.0, 50.0)), "and the page beside it");
}

/// The block's outline keeps the largest rings that fit its 65 535 sides, which can be none of
/// those on the frame: it was then drawn as its rectangle, its polygons said to lie outside it.
#[test]
fn a_small_polygon_among_too_many_larger_ones_shapes_the_frame() {
    let mut polygons: Vec<_> =
        (0..20_000u32).map(|i| vec![square((f64::from(i % 200) * 0.04 + 60.0, f64::from(i / 200) * 0.04), 0.018)]).collect();
    polygons.push(vec![square((0.5, 0.0), 0.017)]);
    crate::approximations::take();
    let pm = page(area_map(polygons), Coord::new(0.0, 0.0), shaped(None), NO_BORDER);
    assert_eq!(crate::approximations::take().into_iter().map(|s| s.text).collect::<Vec<_>>(), Vec::<String>::new());
    assert!(!red_at(&pm, (60.0, 50.0)) && red_at(&pm, (55.0, 50.0)), "cut to the small one");
}

/// Polygons all too narrow for the block's outline, of which it has none, shape a frame that shows
/// them wide enough: one 120° long and 0.8 mm wide on the page.
#[test]
fn a_polygon_too_narrow_for_the_blocks_outline_shapes_the_frame() {
    let long = [(-60.0, -0.02), (60.0, -0.02), (60.0, 0.02), (-60.0, 0.02), (-60.0, -0.02)].map(|(x, y)| Coord::new(x, y)).to_vec();
    let map = area_map(vec![vec![long]]);
    let kind = serde_json::json!({"MapFrame": {"map": "m", "center": {"x": 0.0, "y": 0.0}, "scale": SCALE, "shape": {"Layer": {"layer": "Area"}}}});
    let mut l = Layout::new("Layout", 100.0, 100.0);
    let id = l.add("Massif", (10.0, 10.0, 80.0, 80.0), serde_json::from_value(kind).unwrap());
    assert_eq!(frame_shape_lost(&map, l.element(id).unwrap()), None, "the command that sets it says what the page does");
    crate::approximations::take();
    let pm = page(map, Coord::new(0.0, 0.0), shaped(None), NO_BORDER);
    assert_eq!(crate::approximations::take().into_iter().map(|s| s.text).collect::<Vec<_>>(), Vec::<String>::new());
    assert!(!red_at(&pm, (20.0, 50.0)) && !red_at(&pm, (80.0, 50.0)), "the map along it");
    assert!(red_at(&pm, (30.0, 47.0)) && red_at(&pm, (30.0, 53.0)), "the page beside it");
}

/// Define Projection gives a layer another system and keeps its rows: a frame's own outline, kept
/// by its rows, is made again.
#[test]
fn a_frames_own_outline_follows_the_layers_system() {
    let at = |x: f64| vec![square((x, 45.0), 1.0)];
    let mut map = area_map(vec![at(-40.0), at(40.0), at(0.0)]);
    let drawn = |map: &Map| page(map.clone(), Coord::new(0.0, 45.0), shaped(None), NO_BORDER);
    let [web, world] = [3857, 3395].map(|code| rustgis_data::raster::Crs::from_epsg(code).unwrap());
    let area = map.layers.iter_mut().find(|l| l.name == "Area").unwrap();
    area.dataset = rustgis_data::io::project(&area.dataset, web).unwrap();
    area.touch_geometry();
    let before = drawn(&map);
    let area = map.layers.iter_mut().find(|l| l.name == "Area").unwrap();
    let rows = area.dataset.features.allocation_key();
    area.dataset = rustgis_data::io::define_projection(&area.dataset, world).unwrap();
    area.touch_geometry();
    assert!(rows.ptr_eq(&area.dataset.features.allocation_key()), "the same rows");
    let redefined = drawn(&map);
    assert!(before.data() != redefined.data(), "some 5 mm further north");
    // The same places in rows of their own, read for the first time.
    let area = map.layers.iter_mut().find(|l| l.name == "Area").unwrap();
    let own = area.dataset.features.row(0).and_then(|r| r.geometry().map(Cow::into_owned));
    area.dataset.features.set_geometry(0, own, &mut rustgis_data::ZmDrops::default()).expect("a row");
    area.touch_geometry();
    assert!(redefined.data() == drawn(&map).data(), "cut to where they are now");
}

/// The outline made for a frame is kept for the next draw of the page: an edit of the layer, another
/// buffer and another filter each take their own.
#[test]
fn a_frames_own_outline_follows_the_layer_and_the_shape() {
    let mut map = area_map(vec![vec![square((-40.0, 0.0), 1.0)], vec![square((40.0, 0.0), 1.0)], vec![square((0.0, 0.0), 1.0)]]);
    // Whether the frame shows its map 25 mm and 15 mm to the right of its middle.
    let shown = |map: &Map, shape: &FrameShape| {
        let pm = page(map.clone(), Coord::new(0.0, 0.0), shape.clone(), NO_BORDER);
        (!red_at(&pm, (75.0, 50.0)), !red_at(&pm, (65.0, 50.0)))
    };
    for _ in 0..2 {
        assert_eq!(shown(&map, &buffered(0.0)), (false, true), "a square 40 mm wide");
        assert_eq!(shown(&map, &buffered(10.0)), (true, true), "grown");
        assert_eq!(shown(&map, &buffered(-10.0)), (false, false), "shrunk");
    }
    assert_eq!(shown(&map, &shaped(Some("n <> 3"))), (true, true), "none on the frame: its rectangle");
    let area = map.layers.iter_mut().find(|l| l.name == "Area").unwrap();
    area.dataset
        .features
        .set_geometry(2, Some(Geometry::Polygon(vec![vec![square((0.0, 0.0), 0.5)]])), &mut rustgis_data::ZmDrops::default())
        .expect("the third row");
    area.touch_geometry();
    assert_eq!(shown(&map, &buffered(0.0)), (false, false), "a square 20 mm wide, edited");
}

/// Only the selected features shape the frame when it asks for them (#5083), by the block's outline
/// or its own, and it follows the selection though the layer's rows stay the same; a filter narrows
/// them. With none, it is drawn as its rectangle, and says why.
#[test]
fn a_frame_shaped_by_the_selected_features_follows_the_selection() {
    let selected = |filter: Option<&str>| FrameShape::Layer {
        layer: "Area".into(),
        filter: filter.map(str::to_string),
        buffer: 0.0,
        selected_only: true,
    };
    let select = |map: &mut Map, rows: &[usize]| map.layers.iter_mut().find(|l| l.name == "Area").unwrap().selection = rows.to_vec();
    // The squares left and right of the middle; the second map's reach far past the frame, so it
    // is cut to an outline of its own.
    let near = vec![vec![square((-1.0, 0.0), 0.5)], vec![square((1.0, 0.0), 0.5)]];
    let far = near.iter().cloned().chain([vec![square((-40.0, 0.0), 1.0)], vec![square((40.0, 0.0), 1.0)]]).collect();
    for polygons in [near, far] {
        let mut map = area_map(polygons);
        // Whether the frame shows its map on the left square, on the right one, and in its corner.
        let shown = |map: &Map, filter: Option<&str>| {
            crate::approximations::take();
            let pm = page(map.clone(), Coord::new(0.0, 0.0), selected(filter), NO_BORDER);
            let said: Vec<_> = crate::approximations::take().into_iter().map(|n| n.text).collect();
            ([(30.0, 50.0), (70.0, 50.0), (15.0, 15.0)].map(|at| !red_at(&pm, at)), said.join("; "))
        };
        let last = map.layers.iter().find(|l| l.name == "Area").unwrap().dataset.features.len() - 1;
        for (rows, wanted) in
            [(vec![0, last], [true, last == 1, false]), (vec![1], [false, true, false]), (vec![1, 0, 1], [true, true, false])]
        {
            select(&mut map, &rows);
            assert_eq!(shown(&map, None).0, wanted, "{rows:?} of {}", last + 1);
        }
        assert_eq!(shown(&map, Some("n = 1")).0, [true, false, false], "the filter narrows them");
        let (at, said) = shown(&map, Some("n = 9"));
        assert_eq!(at, [true; 3]);
        let why = "none of the selected features of 'Area' is a polygon with an area that the map draws and the filter picks";
        assert!(said.contains(why), "{said}");
        select(&mut map, &[]);
        let (at, said) = shown(&map, None);
        assert_eq!(at, [true; 3], "its rectangle");
        assert!(said.contains("no feature of 'Area' is selected"), "{said}");
    }
}

/// A frame shaped by the selected features doesn't highlight them (#5083): it is drawn as one whose
/// filter picks the same features, with nothing selected. The map keeps its selection, and another
/// frame its highlight.
#[test]
fn a_frame_shaped_by_the_selected_features_does_not_highlight_them() {
    let map = |rows: &[usize]| {
        let mut map = area_map(vec![vec![square((-1.0, 0.0), 0.5)], vec![square((1.0, 0.0), 0.5)]]);
        map.layers.iter_mut().find(|l| l.name == "Area").unwrap().selection = rows.to_vec();
        map
    };
    let selected = FrameShape::Layer { layer: "area".into(), filter: None, buffer: 1.0, selected_only: true };
    let filtered = FrameShape::Layer { layer: "area".into(), filter: Some("n = 2".into()), buffer: 1.0, selected_only: false };
    let drawn = |map: &mut Map, shape: &FrameShape| {
        let l = frame_layout(Coord::new(0.0, 0.0), shape.clone(), NO_BORDER, 80.0);
        render(&l, std::slice::from_mut(map), 96.0, &PageInfo::default()).unwrap()
    };
    let mut picked = map(&[1]);
    let page = drawn(&mut picked, &selected);
    assert!(page.data() == drawn(&mut map(&[]), &filtered).data());
    assert_eq!(picked.layers.iter().find(|l| l.name == "Area").unwrap().selection, [1]);
    assert!(page.data() != drawn(&mut picked, &filtered).data(), "a frame shaped otherwise highlights the selection");
}

/// A hole of the layer's own too small to stay open under an inward buffer, which would have widened
/// it, is said; one that stays open, one another polygon fills, the gap between two neighbours and an
/// outward buffer, which closes it anyway, say nothing.
#[test]
fn a_hole_an_inward_buffer_closes_is_said() {
    let holed = |r: f64| vec![square((0.0, 0.0), 1.0), square((0.3, 0.2), r).into_iter().rev().collect()];
    let said = |polygons: Vec<Vec<Vec<Coord>>>, buffer: f64| {
        crate::approximations::take();
        page(area_map(polygons), Coord::new(0.0, 0.0), buffered(buffer), NO_BORDER);
        crate::approximations::take().into_iter().map(|s| (s.loss, s.text)).collect::<Vec<_>>()
    };
    // Holes 0.06 and 0.2 mm across on the page.
    for r in [0.0015, 0.005] {
        let told = said(vec![holed(r)], -2.0);
        assert_eq!(
            told,
            [(
                Some(LossCode::ApproximatedFrameShape),
                "Layout \"Layout\", Massif (2): 1 hole(s) of 'Area' no wider than 0.3 mm on the page were closed, where the inward buffer of 2 mm would have widened them"
                    .to_string()
            )],
            "{r}"
        );
    }
    // One 0.1 mm wide and 8 mm long, askew.
    let askew = [(0.1, 0.1), (0.4, 0.4), (0.404, 0.396), (0.104, 0.096), (0.1, 0.1)].map(|(x, y)| Coord::new(x, y)).to_vec();
    assert_eq!(said(vec![vec![square((0.0, 0.0), 1.0), askew]], -2.0).len(), 1, "askew");
    for r in [0.01, 0.025] {
        assert_eq!(said(vec![holed(r)], -2.0), [], "a hole 0.4 mm across, or a millimetre, stays open");
    }
    assert_eq!(said(vec![holed(0.005), vec![square((0.3, 0.2), 0.005)]], -2.0), [], "another polygon fills it");
    assert_eq!(said(vec![holed(0.005), vec![square((0.3, 0.2), 0.0025)]], -2.0).len(), 1, "another lies in the middle of it");
    // Filled by two, one lying over the ground round it too, and the middle of neither.
    let halves = [(0.29, 0.3), (0.3, 0.305)].map(|(west, east)| {
        vec![[(west, 0.19), (east, 0.19), (east, 0.21), (west, 0.21), (west, 0.19)].map(|(x, y)| Coord::new(x, y)).to_vec()]
    });
    let [west, east] = halves;
    assert_eq!(said(vec![holed(0.005), west.clone(), east], -2.0), [], "two fill it");
    assert_eq!(said(vec![holed(0.005), west], -2.0).len(), 1, "one fills half of it");
    assert_eq!(said(vec![holed(0.005)], 2.0), [], "an outward buffer closes it anyway");
    assert_eq!(said(vec![holed(0.005)], 0.0), [], "and without one it is cut");
    let beside = |x: f64| [(x, -1.0), (x + 1.0, -1.0), (x + 1.0, 1.0), (x, 1.0), (x, -1.0)].map(|(x, y)| Coord::new(x, y)).to_vec();
    assert_eq!(said(vec![vec![beside(-1.0)], vec![beside(0.01)]], -2.0), [], "a gap of 0.2 mm between neighbours");
}

/// A frame over another has a viewport of its own only as a rectangle: one shaped by polygons is
/// left out, and one drawn as its rectangle, as its polygons can't shape it, isn't. Asking says
/// nothing that drawing the page doesn't.
#[test]
fn a_frame_drawn_as_its_rectangle_is_georeferenced_as_one() {
    let over = |layer: &str| {
        let mut layout = Layout::new("Layout", 100.0, 100.0);
        for (name, at, shape) in [
            ("Main", (10.0, 10.0, 80.0, 80.0), serde_json::json!("Rectangle")),
            ("Inset", (20.0, 20.0, 30.0, 30.0), serde_json::json!({"Layer": {"layer": layer}})),
        ] {
            let kind = serde_json::json!({"MapFrame": {"map": "m", "center": {"x": 0.0, "y": 0.0}, "scale": SCALE, "shape": shape}});
            layout.add(name, at, serde_json::from_value(kind).unwrap());
        }
        crate::approximations::take();
        let geo = frame_viewports(&layout, &[area_map(vec![vec![square((0.0, 0.0), 0.5)]])], 254.0);
        assert!(crate::approximations::take().is_empty());
        (geo.viewports.iter().filter(|v| v.name == "Inset").count(), geo.left_out.into_iter().map(|l| l.1).collect::<Vec<_>>())
    };
    assert_eq!(over("Area"), (0, vec!["Inset".to_string()]));
    assert_eq!(over("Nowhere"), (1, vec![]));
}

/// Rectangles in a 100 × 100 mm frame's unit square, each from its left, top, right and bottom in mm,
/// anticlockwise on the page as polygons are placed.
fn boxes(boxes: &[(f64, f64, f64, f64)]) -> Vec<Vec<(f64, f64)>> {
    boxes.iter().map(|&(l, t, r, b)| [(l, t), (l, b), (r, b), (r, t)].map(|(x, y)| (x / 100.0, y / 100.0)).to_vec()).collect()
}

/// The area of `rings` on that frame, in mm².
fn on_page(rings: &[Vec<(f64, f64)>]) -> f64 {
    super::super::frame::in_box(rings).1.abs() / 2.0 * 10_000.0
}

const HUNDRED: (f64, f64) = (100.0, 100.0);

/// With a buffer a gap of 0.25 mm is closed, and one of 0.4 mm isn't; an outward buffer narrower
/// than what closes gaps grows the polygons by no more than itself; and a polygon smaller than the
/// detail kept is still grown to a circle.
#[test]
fn a_buffer_closes_hairline_gaps_and_keeps_wider_ones_and_specks() {
    use super::super::frame::buffered;
    let pair = |gap: f64| boxes(&[(20.0, 20.0, 40.0, 40.0), (40.0 + gap, 20.0, 60.0 + gap, 40.0)]);
    assert_eq!(buffered(&pair(0.25), -2.0, HUNDRED).unwrap().len(), 1, "a hairline gap is closed");
    let apart = buffered(&pair(0.4), -2.0, HUNDRED).unwrap();
    assert_eq!(apart.len(), 2, "a wider one stays");
    // Two squares of 16 mm, 128 mm round, within 0.05 mm all along.
    assert!((on_page(&apart) - 2.0 * 16.0 * 16.0).abs() < 128.0 * 0.05, "each 2 mm in: {}", on_page(&apart));
    let one = boxes(&[(20.0, 20.0, 40.0, 40.0)]);
    let slightly = on_page(&buffered(&one, 0.1, HUNDRED).unwrap());
    assert!((slightly - (400.0 + 80.0 * 0.1 + std::f64::consts::PI * 0.01)).abs() < 0.02, "grown by 0.1 mm: {slightly}");
    let speck = on_page(&buffered(&boxes(&[(50.0, 50.0, 50.05, 50.05)]), 3.0, HUNDRED).unwrap());
    assert!((speck - std::f64::consts::PI * 9.0).abs() < 2.0, "a circle 3 mm round: {speck}");
}

/// Detail too fine to see on the page goes only with a buffer: without one, the frame keeps every
/// corner of its polygons.
#[test]
fn detail_is_thinned_only_with_a_buffer() {
    let coast: Vec<Coord> = (0..=2000u32)
        .map(|i| {
            let (turn, r) = (f64::from(i % 2000) / 2000.0 * std::f64::consts::TAU, 1.0 + f64::from(i % 2) * 0.002);
            Coord::new(r * turn.cos(), r * turn.sin())
        })
        .collect();
    let map = area_map(vec![vec![coast]]);
    let view = View {
        width: 80.0,
        height: 80.0,
        pixels_per_point: 1.0,
        camera: rustgis_map::Camera::new(Coord::new(0.0, 0.0), 111_319.49 / 20.0),
        sky: false,
    };
    let corners = |buffer: f64| {
        let rings = super::super::frame::layer_rings(&map, &view, &buffered(buffer), (80.0, 80.0)).unwrap().unwrap();
        rings.iter().map(Vec::len).sum::<usize>()
    };
    assert_eq!(corners(0.0), 2000);
    assert!(corners(2.0) < 300, "{}", corners(2.0));
}

/// A buffer is worked out up to a set amount of corners × millimetres, so that many polygons and
/// a wide buffer are refused rather than end the program for want of memory.
#[test]
fn a_buffer_too_much_to_work_out_is_refused() {
    use super::super::frame::{BUFFER_JOINS_MM, BUFFER_MOST, buffered};
    let many: Vec<_> = (0..1600u32)
        .map(|i| (f64::from(i % 40) * 2.5, f64::from(i / 40) * 2.5))
        .map(|(x, y)| (x + 0.5, y + 0.5, x + 2.0, y + 2.0))
        .collect();
    let many = boxes(&many);
    let corners = buffered(&many, -100.0, HUNDRED).expect_err("too much");
    // An inward buffer counts twice: just under the most it is worked out, and leaves nothing.
    let at = BUFFER_MOST / (2 * corners) as f64;
    assert_eq!(buffered(&many, -at * 0.999, HUNDRED), Ok(Vec::new()));
    assert_eq!(buffered(&many, -at * 1.001, HUNDRED), Err(corners));
    // An outward one counts up to where the polygons have met, however wide it is.
    let met = (BUFFER_MOST / BUFFER_JOINS_MM) as usize;
    assert!(corners > met && buffered(&many, 100.0, HUNDRED) == Err(corners));
    let few = &many[..225];
    assert!(on_page(&buffered(few, 100.0, HUNDRED).unwrap()) > 9_990.0, "a few hundred polygons take the widest");
}

/// Polygons that lie over one another, as service areas do, are refused before the pass that joins
/// them when too many of their sides meet, though what they join into has few corners.
#[test]
fn too_many_overlapping_polygons_are_refused_before_they_are_joined() {
    use super::super::frame::buffered;
    let over = |n: u32| {
        let ring = |i: u32| {
            let (x, y) = (40.0 + f64::from(i % 50) * 0.37, 40.0 + f64::from(i / 50) * 0.41);
            (0..8u32)
                .map(|k| f64::from(k) / 8.0 * std::f64::consts::TAU)
                .map(move |a| ((x + 15.0 * a.cos()) / 100.0, (y + 15.0 * a.sin()) / 100.0))
        };
        (0..n).map(|i| ring(i).collect()).collect::<Vec<Vec<_>>>()
    };
    assert_eq!(buffered(&over(200), 2.0, HUNDRED).map(|r| r.len()), Ok(1));
    assert_eq!(buffered(&over(2000), 2.0, HUNDRED), Err(16_000));
    // However many, polygons apart from one another are joined.
    let apart: Vec<_> =
        (0..2000u32).map(|i| (f64::from(i % 50) * 2.0, f64::from(i / 50) * 2.0)).map(|(x, y)| (x, y, x + 1.0, y + 1.0)).collect();
    assert!(buffered(&boxes(&apart), 0.2, HUNDRED).is_ok());
}

/// On a map zoomed far out, ten thousand polygons within half a millimetre of the page are taken as
/// the few squares they cover, so growing them doesn't cross each with every other; a larger polygon
/// beside them stays as it is.
#[test]
fn polygons_too_small_to_see_are_grown_as_one() {
    use super::super::frame::{buffered, no_specks};
    let crowd: Vec<_> = (0..10_000u32)
        .map(|i| (50.0 + f64::from(i % 100) * 0.005, 50.0 + f64::from(i / 100) * 0.005))
        .map(|(x, y)| (x, y, x + 0.004, y + 0.004))
        .collect();
    let crowd = boxes(&crowd);
    let mut rings: Vec<Vec<_>> = crowd.iter().map(|r| r.iter().map(|&(x, y)| (x * 100.0, y * 100.0)).collect()).collect();
    let large = vec![(10.0, 10.0), (20.0, 10.0), (20.0, 20.0), (10.0, 20.0)];
    rings.push(large.clone());
    let few = no_specks(rings);
    assert!(few.contains(&large) && (20..=40).contains(&few.len()), "{}", few.len());
    // Half a millimetre across, grown by 3 mm: a circle some 6.5 mm wide.
    let grown = buffered(&crowd, 3.0, HUNDRED).unwrap();
    assert!(grown.len() == 1 && (on_page(&grown) - 34.5).abs() < 3.0, "{}", on_page(&grown));
}

/// A polygon smaller than the detail kept is grown though it has a hole, which is closed, rather
/// than lost to it: both lie in one place of the grid, the hole the other way round.
#[test]
fn a_speck_with_a_hole_is_grown_as_one() {
    // 0.06 mm across on the page with a hole of 0.03 mm, a little off the frame's centre.
    let speck = || vec![square((0.002, 0.002), 0.0015), square((0.002, 0.002), 0.0007)];
    crate::approximations::take();
    let pm = page(area_map(vec![speck()]), Coord::new(0.0, 0.0), buffered(3.0), NO_BORDER);
    assert!(crate::approximations::take().is_empty(), "shaped, nothing is said");
    assert!(!red_at(&pm, (50.0, 50.0)) && !red_at(&pm, (52.0, 50.0)), "3 mm round it is the map");
    assert!(red_at(&pm, (54.0, 50.0)) && red_at(&pm, (15.0, 15.0)), "and the rest the page");
}

/// A drawing no longer wanted, or an export cancelled, gives the polygons back as they were, without
/// the second pass.
#[test]
fn a_buffer_stops_when_its_drawing_does() {
    use std::sync::{Arc, atomic::AtomicBool};
    let one = boxes(&[(20.0, 20.0, 40.0, 40.0)]);
    let unchanged = || super::super::frame::buffered(&one, 5.0, HUNDRED).as_ref() == Ok(&one);
    assert!(!unchanged(), "a drawing still wanted grows it");
    let asked = || Arc::new(AtomicBool::new(true));
    {
        let _stop = crate::cancel::install(asked());
        assert!(unchanged(), "a drawing no longer wanted");
    }
    let _cancel = rustgis_data::progress::also_stop_when(asked());
    assert!(unchanged(), "an export cancelled");
}

/// Nor are the holes it closed counted, which looks at the polygons round each.
#[test]
fn a_drawing_no_longer_wanted_counts_no_closed_holes() {
    use std::sync::{Arc, atomic::AtomicBool};
    let holes = [0.3, -0.3].map(|x| square((x, 0.2), 0.005).into_iter().rev().collect());
    let map = area_map(vec![[vec![square((0.0, 0.0), 1.0)], holes.to_vec()].concat()]);
    let camera = rustgis_map::layout::frame_camera(&map, Coord::new(0.0, 0.0), SCALE, 0.0, 0.0);
    let view = View { width: 80.0 * PT_PER_MM, height: 80.0 * PT_PER_MM, pixels_per_point: 1.0, camera, sky: false };
    let said = || {
        crate::approximations::take();
        assert!(super::super::frame::layer_rings(&map, &view, &buffered(-2.0), (80.0, 80.0)).is_some_and(|r| r.is_ok()));
        crate::approximations::take().len()
    };
    assert_eq!(said(), 1, "a drawing still wanted says them");
    let asked = || Arc::new(AtomicBool::new(true));
    {
        let _stop = crate::cancel::install(asked());
        assert_eq!(said(), 0, "a drawing no longer wanted");
    }
    let _cancel = rustgis_data::progress::also_stop_when(asked());
    assert_eq!(said(), 0, "an export cancelled");
}

/// On a frame wider than it is high, the buffer is as wide across as down.
#[test]
fn a_buffer_is_as_wide_across_a_frame_as_down_it() {
    // The frame runs from 10 to 50 mm down; the square, from 40 to 60 mm across and 20 to 40 down.
    let pm = page_of(area_map(vec![vec![square((0.0, 0.0), 0.5)]]), Coord::new(0.0, 0.0), buffered(4.0), NO_BORDER, 40.0);
    assert!(!red_at(&pm, (37.0, 30.0)) && red_at(&pm, (35.0, 30.0)), "4 mm across");
    assert!(!red_at(&pm, (50.0, 17.0)) && red_at(&pm, (50.0, 15.0)), "and 4 mm down");
}

/// Where the frame's box cuts the polygons, a buffer doesn't move the cut: a C whose back is off
/// the frame's left side, shrunk, still reaches that side.
#[test]
fn a_buffer_leaves_the_frames_side_where_it_cuts_the_polygons() {
    // The C's lower arm runs from 60 to 80 mm down, past the frame's left side at 10 mm.
    let c = [(-5.0, -1.5), (1.0, -1.5), (1.0, -0.5), (-4.0, -0.5), (-4.0, 0.5), (1.0, 0.5), (1.0, 1.5), (-5.0, 1.5), (-5.0, -1.5)];
    let c = c.iter().map(|&(x, y)| Coord::new(x, y)).collect();
    let pm = page(area_map(vec![vec![c]]), Coord::new(0.0, 0.0), buffered(-2.0), NO_BORDER);
    assert!(!red_at(&pm, (11.0, 70.0)), "the arm reaches the frame's side");
    assert!(red_at(&pm, (11.0, 61.0)) && !red_at(&pm, (11.0, 63.0)), "and is 2 mm narrower along it");
}

#[test]
fn a_frame_shaped_by_a_layer_keeps_holes_and_joins_polygons_that_overlap() {
    // A hole 0.4° each way (some 16 mm across) is the page.
    let holed = area_map(vec![vec![square((0.0, 0.0), 1.0), square((0.0, 0.0), 0.4).into_iter().rev().collect()]]);
    let pm = page(holed, Coord::new(0.0, 0.0), shaped(None), NO_BORDER);
    assert!(red_at(&pm, (50.0, 50.0)), "the hole");
    assert!(!red_at(&pm, (50.0, 64.0)), "the ring round it");
    // Two squares overlapping: their overlap is shown, not cut out.
    let two = area_map(vec![vec![square((-0.4, 0.0), 0.6)], vec![square((0.4, 0.0), 0.6)]]);
    let pm = page(two, Coord::new(0.0, 0.0), shaped(None), NO_BORDER);
    assert!(!red_at(&pm, (50.0, 50.0)) && !red_at(&pm, (36.0, 50.0)) && !red_at(&pm, (64.0, 50.0)));
    // A filter picks the polygons: the second square alone, right of the middle.
    let two = area_map(vec![vec![square((-0.4, 0.0), 0.6)], vec![square((0.4, 0.0), 0.6)]]);
    let pm = page(two, Coord::new(0.0, 0.0), shaped(Some("n = 2")), NO_BORDER);
    assert!(red_at(&pm, (36.0, 50.0)) && !red_at(&pm, (64.0, 50.0)));
}

#[test]
fn a_frame_shaped_by_a_layer_has_its_border_along_the_polygons() {
    let blue = Rgba::rgb(0x1F, 0x4E, 0x9A);
    let pm = page(area_map(vec![vec![square((0.0, 0.0), 1.0)]]), Coord::new(0.0, 0.0), shaped(None), (blue, 3.0));
    let bluish = |x: u32, y: u32| {
        let (r, _, b) = rgb(&pm, x, y);
        i32::from(b) - i32::from(r) > 30
    };
    let count = |(x0, y0): (f64, f64), (x1, y1): (f64, f64)| {
        let px = |mm: f64| (mm * PT_PER_MM) as u32;
        (px(y0)..px(y1)).flat_map(|y| (px(x0)..px(x1)).map(move |x| (x, y))).filter(|&(x, y)| bluish(x, y)).count()
    };
    assert!(count((25.0, 25.0), (75.0, 75.0)) > 0, "along the square");
    assert_eq!(count((8.0, 8.0), (25.0, 25.0)), 0, "not along the frame's box");
    // A C open to the right, its back off the frame's left side (the frame reaches 2° each way, at
    // 20 mm a degree): cut to the box, its arms' border stops at the frame, and none runs along the
    // frame's side, past the arms or across the gap between them.
    let c = [(-5.0, -1.5), (1.0, -1.5), (1.0, -0.5), (-4.0, -0.5), (-4.0, 0.5), (1.0, 0.5), (1.0, 1.5), (-5.0, 1.5), (-5.0, -1.5)];
    let c = c.iter().map(|&(x, y)| Coord::new(x, y)).collect();
    let pm = page(area_map(vec![vec![c]]), Coord::new(0.0, 0.0), shaped(None), (blue, 3.0));
    let bluish = |x: u32, y: u32| {
        let (r, _, b) = rgb(&pm, x, y);
        i32::from(b) - i32::from(r) > 30
    };
    let count = |(x0, y0): (f64, f64), (x1, y1): (f64, f64)| {
        let px = |mm: f64| (mm * PT_PER_MM) as u32;
        (px(y0)..px(y1)).flat_map(|y| (px(x0)..px(x1)).map(move |x| (x, y))).filter(|&(x, y)| bluish(x, y)).count()
    };
    assert_eq!(count((2.0, 15.0), (9.5, 85.0)), 0, "nothing past the frame's left side");
    assert_eq!(count((9.0, 22.0), (12.0, 38.0)) + count((9.0, 42.0), (12.0, 58.0)) + count((9.0, 62.0), (12.0, 78.0)), 0, "none along it");
    assert!(red_at(&pm, (15.0, 50.0)), "the page between the arms");
    assert!(count((15.0, 38.0), (60.0, 42.0)) > 0, "the border along an arm");
}

#[test]
fn a_frame_its_polygons_cant_shape_is_drawn_as_its_rectangle_and_says_why() {
    let one = || area_map(vec![vec![square((0.0, 0.0), 1.0)]]);
    let centre = Coord::new(0.0, 0.0);
    let mut globe = one();
    globe.set_projection(rustgis_map::Projection::Globe);
    // An L round the frame's lower left, outside it (the frame reaches 2° each way), though the
    // box round the L covers the frame.
    let bent = || {
        let corners = [(-5.0, -5.0), (5.0, -5.0), (5.0, -3.0), (-3.0, -3.0), (-3.0, 5.0), (-5.0, 5.0), (-5.0, -5.0)];
        area_map(vec![vec![corners.iter().map(|&(x, y)| Coord::new(x, y)).collect()]])
    };
    // A square round the frame, with a hole round it too: the frame shows only the hole.
    let holed = || area_map(vec![vec![square((0.0, 0.0), 5.0), square((0.0, 0.0), 3.0)]]);
    let named = |layer: &str, filter: Option<&str>| FrameShape::Layer {
        layer: layer.into(),
        filter: filter.map(str::to_string),
        buffer: 0.0,
        selected_only: false,
    };
    for (map, center, shape, why) in [
        (one(), centre, named("Nowhere", None), "the frame's map has no layer named 'Nowhere'"),
        (one(), centre, named("Points", None), "'Points' isn't a polygon layer"),
        (one(), centre, named("Area", Some("n = 99")), "the filter picks no polygon of 'Area' with an area"),
        (one(), centre, named("Area", Some("n === ")), "the filter on 'Area' doesn't read"),
        (one(), Coord::new(60.0, 0.0), named("Area", None), "the polygons of 'Area' it takes lie wholly outside the frame"),
        (bent(), centre, named("Area", None), "the polygons of 'Area' it takes lie wholly outside the frame"),
        (holed(), centre, named("Area", None), "the polygons of 'Area' it takes lie wholly outside the frame"),
        (globe, centre, named("Area", None), "a frame on a globe isn't shaped by polygons yet"),
        (one(), centre, buffered(-25.0), "an inward buffer of 25 mm leaves nothing of the polygons of 'Area' in the frame"),
        // 1.5 mm of a square on the frame, all of it taken off by the buffer, though not all the square.
        (one(), Coord::new(2.902, 0.0), buffered(-2.0), "an inward buffer of 2 mm leaves nothing of the polygons of 'Area' in the frame"),
        (
            tiles(40),
            centre,
            buffered(100.0),
            "corners of the polygons of 'Area' is too much to work out: use a smaller buffer, or a filter that takes fewer polygons",
        ),
        // Off the frame, or round it with the frame in a hole, with a buffer either way, they lie
        // outside it.
        (one(), Coord::new(60.0, 0.0), buffered(4.0), "the polygons of 'Area' it takes lie wholly outside the frame"),
        (one(), Coord::new(60.0, 0.0), buffered(-4.0), "the polygons of 'Area' it takes lie wholly outside the frame"),
        (holed(), centre, buffered(4.0), "the polygons of 'Area' it takes lie wholly outside the frame"),
    ] {
        crate::approximations::take();
        let pm = page(map, center, shape, NO_BORDER);
        assert!(!red_at(&pm, (15.0, 15.0)), "{why}: drawn as its rectangle");
        let said = crate::approximations::take();
        assert!(
            said.iter().any(|s| s.loss == Some(LossCode::ChangedFrameShape)
                && s.text.contains(why)
                && s.text.contains("Massif (2): the map frame is drawn as its rectangle")),
            "{why}: {said:?}"
        );
    }
}

#[test]
fn why_a_layer_gives_no_polygons_is_said_by_its_case() {
    let mut map = area_map(vec![vec![square((0.0, 0.0), 1.0)]]);
    assert_eq!(unshaped_reason(&map, "area", None), "'area' has no polygon with an area");
    let mut streamed = map.clone();
    streamed.layers.iter_mut().find(|l| l.name == "Area").unwrap().source = Some(Default::default());
    assert_eq!(unshaped_reason(&streamed, "Area", None), "'Area' is read in place, so not all its polygons are loaded");
    let mut twin = map.layers.iter().find(|l| l.name == "Area").unwrap().clone();
    twin.id = 9;
    map.layers.push(twin);
    assert_eq!(unshaped_reason(&map, "Area", None), "the frame's map has 2 layers named 'Area'");
}

#[test]
fn a_frame_shaped_by_a_layer_writes_its_credit_inside_the_polygons() {
    let mut map = area_map(vec![vec![square((0.0, 0.0), 1.0)]]);
    map.layers.iter_mut().find(|l| l.name == "Area").unwrap().credit = Some("Massif survey".into());
    let pm = page(map, Coord::new(0.0, 0.0), shaped(None), NO_BORDER);
    // The credit's dark letters, in the square (30 to 70 mm each way): in the box's corner, where
    // a rectangle's credit goes, the cut would have hidden it.
    let px = |mm: f64| (mm * PT_PER_MM) as u32;
    let dark = (px(30.0)..px(70.0))
        .flat_map(|y| (px(30.0)..px(70.0)).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let (r, g, b) = rgb(&pm, x, y);
            r.max(g).max(b) < 90
        })
        .count();
    assert!(dark > 20, "{dark} dark pixels of the credit in the square");
}

/// A ring cut to the frame's box draws its border as one line from one side along the box to the
/// next, though the run crosses its first corner, so that corner is joined as the others are.
#[test]
fn a_cut_rings_border_is_one_line_across_its_first_corner() {
    use tiny_skia::PathSegment;
    let ring = vec![(0.25, 0.75), (1.0, 0.75), (1.0, 0.25), (0.25, 0.25)];
    let r = tiny_skia::Rect::from_xywh(0.0, 0.0, 100.0, 100.0).unwrap();
    let path = crate::layout::frame::rings_border(&[ring], r).unwrap();
    let starts = path.segments().filter(|s| matches!(s, PathSegment::MoveTo(_))).count();
    assert_eq!(starts, 1);
}

/// A polygon across the edge of a world projection's map is drawn there in two pieces, so it
/// can't shape a frame; one with a corner on the edge, as polygons split along the antimeridian
/// have, can.
#[test]
fn a_polygon_across_a_world_maps_edge_is_told_apart_from_one_along_it() {
    let mut robinson = Map::new("m");
    robinson.set_projection(rustgis_map::Projection::Custom("ESRI:54030".into()));
    let rustgis_map::projection::Flat::Custom(p) = robinson.flat() else { panic!("Robinson is a projection") };
    let edge = *p.edge().unwrap();
    let crosses = |ring: Vec<Coord>| crate::layout::frame::crosses_edge(&ring, &edge);
    assert!(crosses(square((180.0, 0.0), 1.0)));
    assert!(crosses(square((-180.0, 10.0), 2.0)));
    assert!(!crosses(square((179.0, 0.0), 1.0)));
    assert!(!crosses(square((-179.0, 0.0), 1.0)));
    assert!(!crosses(square((0.0, 0.0), 30.0)));
    // A frame on the map over such a polygon is drawn as its rectangle, and says why.
    let mut map = area_map(vec![vec![square((180.0, 0.0), 1.0)]]);
    map.set_projection(rustgis_map::Projection::Custom("ESRI:54030".into()));
    crate::approximations::take();
    page(map, Coord::new(179.5, 0.0), shaped(None), NO_BORDER);
    let said = crate::approximations::take();
    assert!(
        said.iter().any(|s| s.loss == Some(LossCode::ChangedFrameShape) && s.text.contains("crosses the edge of the frame's map")),
        "{said:?}"
    );
}

/// A corner of a wide polygon a hair past the edge of a world projection's map isn't in the block's
/// outline, but keeps the frame from having its own: cut to the block's, the frame says how coarse
/// it is there.
#[test]
fn a_frame_cut_to_a_coarse_outline_for_want_of_its_own_says_so() {
    let said = |past: f64| {
        let ring =
            [(100.0, -20.0), (179.98, -20.0), (179.98, 0.0), (past, 0.005), (179.98, 0.01), (179.98, 20.0), (100.0, 20.0), (100.0, -20.0)];
        let mut map = area_map(vec![vec![ring.map(|(x, y)| Coord::new(x, y)).to_vec()]]);
        map.set_projection(rustgis_map::Projection::Custom("ESRI:54030".into()));
        crate::approximations::take();
        let pm = page(map, Coord::new(100.0, 0.0), shaped(None), NO_BORDER);
        // Straight between corners 20° north and south, which Robinson draws nearer its middle.
        assert!(red_at(&pm, (12.0, 50.0)) && !red_at(&pm, (16.0, 50.0)), "{past}: cut along its west side");
        crate::approximations::take().into_iter().map(|s| (s.loss, s.text)).collect::<Vec<_>>()
    };
    assert_eq!(said(179.99), [], "its own outline");
    let told = said(180.01);
    assert!(
        told.len() == 1
            && told[0].0 == Some(LossCode::ApproximatedFrameShape)
            && told[0].1.contains("the map frame is cut to a coarse outline of 'Area', its corners up to 0.")
            && told[0].1.contains(" mm apart on the page"),
        "{told:?}"
    );
}

/// A frame whose centre its map's projection can't place is drawn where the map's own view is. Off the
/// projection there, with its middle and corners on no place of the map, how coarse the block's
/// outline is on it isn't known: it takes its own, which keeps a strip the block's leaves out. With
/// no polygon on it, only that is said.
#[test]
fn a_frame_with_its_middle_and_corners_off_the_map_takes_its_own_outline() {
    let drawn = |polygons: Vec<Vec<Coord>>| {
        let mut map = area_map(polygons.into_iter().map(|ring| vec![ring]).collect());
        // Equal-area round the south pole, a disc some 12,700 km in radius: the frame's lower side
        // enters it from above, 10,700 km from the pole.
        map.set_projection(rustgis_map::Projection::Custom("ESRI:102020".into()));
        map.camera.center = Coord::new(0.0, 1.87e7);
        let centre = Coord::new(0.0, 90.0);
        assert!(map.to_map(centre).is_none());
        let kind = serde_json::json!({"MapFrame": {"map": "m", "center": {"x": centre.x, "y": centre.y}, "scale": 2e8, "shape": {"Layer": {"layer": "Area"}}}});
        let mut l = Layout::new("Layout", 100.0, 100.0);
        let id = l.add("Massif", (10.0, 10.0, 80.0, 80.0), serde_json::from_value(kind).unwrap());
        let lost = frame_shape_lost(&map, l.element(id).unwrap());
        crate::approximations::take();
        render(&l, &mut [map], 96.0, &PageInfo::default()).unwrap();
        (lost, crate::approximations::take().into_iter().map(|s| (s.loss, s.text)).collect::<Vec<_>>())
    };
    let far = || vec![square((-170.0, -60.0), 1.0), square((170.0, -60.0), 1.0)];
    // 14 km wide, under the block's 19 km, and 0.1 mm on the page.
    let strip = [(-0.065, 27.0), (0.065, 27.0), (0.065, 30.0), (-0.065, 30.0), (-0.065, 27.0)].map(|(x, y)| Coord::new(x, y)).to_vec();
    assert_eq!(drawn([far(), vec![strip]].concat()), (None, vec![]), "shaped by the strip");
    let (lost, said) = drawn(far());
    assert_eq!(lost, None);
    assert!(
        said.len() == 1 && said[0].0 == Some(LossCode::ChangedFrameShape) && said[0].1.contains("lie wholly outside the frame"),
        "{said:?}"
    );
}

/// Polygons thinned away from the shape (a strip some 1100 m by 5 m beside a square) are said at
/// each draw, with their code, as a project opened or a layout exported draws them, when they lie
/// on the frame; polygons that lose nothing there say nothing (#3457).
#[test]
fn a_frame_shape_thinned_from_its_polygons_is_said_when_drawn() {
    let strip = |x: f64| [(x, 0.0), (x + 0.01, 0.0), (x + 0.01, 0.00005), (x, 0.00005), (x, 0.0)].map(|(x, y)| Coord::new(x, y)).to_vec();
    let thinned = |polygons| {
        crate::approximations::take();
        page(area_map(polygons), Coord::new(0.0, 0.0), shaped(None), NO_BORDER);
        crate::approximations::take()
            .into_iter()
            .filter(|s| s.loss == Some(LossCode::ApproximatedFrameShape))
            .map(|s| s.text)
            .collect::<Vec<_>>()
    };
    let said = thinned(vec![vec![square((0.0, 0.0), 1.0)], vec![strip(1.5)]]);
    assert!(said.len() == 1 && said[0].contains("Massif (2): 1 ring(s) of 'Area' were left out of the map frame"), "{said:?}");
    assert!(thinned(vec![vec![square((0.0, 0.0), 1.0)]]).is_empty());
    // Off the frame, 20° away, the strip isn't missed. Nor is the wide layer it makes thinned more.
    assert!(thinned(vec![vec![square((0.0, 0.0), 1.0)], vec![strip(20.0)]]).is_empty());
    // With the wide layer thinned at the frame's scale, the strip on the frame is said in its millimetres.
    let said = thinned(vec![vec![square((0.0, 0.0), 1.0)], vec![square((40.0, 0.0), 1.0)], vec![strip(1.5)]]);
    let lost = "Layout \"Layout\", Massif (2): 1 ring(s) of 'Area' were left out of the map frame: those narrower than 0.05 mm on the page";
    assert!(said.len() == 1 && said[0].starts_with(lost), "{said:?}");
}

/// [`page`] with the frame casting `shadow`, 3 mm right and down, hard-edged, black at half (#3458).
fn shadowed(map: Map, shape: FrameShape, border: (Rgba, f64), shadow: bool) -> Pixmap {
    let mut l = frame_layout(Coord::new(0.0, 0.0), shape, border, 80.0);
    let black = Rgba::rgb(0, 0, 0);
    let shadow = shadow.then_some(rustgis_map::layout::Shadow { dx: 3.0, dy: 3.0, blur: 0.0, color: black, opacity: 0.5 });
    l.elements.iter_mut().filter(|e| matches!(e.kind, ElementKind::MapFrame { .. })).for_each(|e| e.shadow = shadow);
    render(&l, &mut [map], 96.0, &PageInfo::default()).unwrap()
}

/// Whether the red page is shaded at `(x, y)` mm: darker than its own red, not the map.
fn shaded_at(pm: &Pixmap, (x, y): (f64, f64)) -> bool {
    let (r, g, b) = rgb(pm, (x * PT_PER_MM) as u32, (y * PT_PER_MM) as u32);
    (90..200).contains(&r) && g < 60 && b < 60
}

/// A round map frame casts a round shadow (#3458): below and right of the circle, and none in the
/// corner of its box, which the page shows round the circle.
#[test]
fn a_round_frame_casts_a_round_shadow() {
    let one = || area_map(vec![vec![square((0.0, 0.0), 1.0)]]);
    let (plain, cast) = (shadowed(one(), FrameShape::Circle, NO_BORDER, false), shadowed(one(), FrameShape::Circle, NO_BORDER, true));
    // The circle is 80 mm across about (50, 50); its shadow about (53, 53).
    for at in [(91.5, 53.0), (53.0, 91.5)] {
        assert!(red_at(&plain, at), "{at:?} on the plain page");
        assert!(shaded_at(&cast, at), "{at:?}: {:?}", rgb(&cast, (at.0 * PT_PER_MM) as u32, (at.1 * PT_PER_MM) as u32));
    }
    // The corner of its box, past the circle and its shadow: the page, as the frame shows it.
    for at in [(86.0, 86.0), (88.0, 20.0)] {
        assert!(red_at(&cast, at), "{at:?}");
    }
    // Above and left of it, none.
    assert!(red_at(&cast, (8.5, 50.0)) && red_at(&cast, (50.0, 8.5)));
}

/// A frame shaped by a layer's polygons casts its shadow along them, with its border (#3457,
/// #3458): beside the square it is cut to, not across the rest of its box; drawn as its rectangle,
/// when they can't shape it, it casts as one.
#[test]
fn a_frame_shaped_by_a_layer_casts_its_shadow_along_the_polygons() {
    let one = || area_map(vec![vec![square((0.0, 0.0), 1.0)]]);
    // The square is some 40 mm across, from 30 to 70 mm; its shadow from 33 to 73 mm.
    let plain = shadowed(one(), shaped(None), NO_BORDER, false);
    let cast = shadowed(one(), shaped(None), NO_BORDER, true);
    for at in [(71.5, 50.0), (50.0, 71.5)] {
        assert!(red_at(&plain, at), "{at:?} on the plain page");
        assert!(shaded_at(&cast, at), "{at:?}");
    }
    for at in [(76.0, 50.0), (50.0, 76.0), (85.0, 85.0), (28.0, 50.0)] {
        assert!(red_at(&cast, at), "{at:?}: none past the square's shadow");
    }
    // Its border casts too: 4 mm wide (some 15 points), it reaches 2 mm past the square.
    let bordered = shadowed(one(), shaped(None), (Rgba::rgb(0, 0, 0), 15.1), true);
    assert!(shaded_at(&bordered, (74.0, 50.0)), "the border's shadow");
    assert!(red_at(&cast, (74.0, 50.0)));
    // Polygons that can't shape it (a filter that picks none): its rectangle, and its rectangle's
    // shadow.
    crate::approximations::take();
    let unshaped = shadowed(one(), shaped(Some("n = 99")), NO_BORDER, true);
    crate::approximations::take();
    assert!(shaded_at(&unshaped, (91.5, 50.0)) && shaded_at(&unshaped, (50.0, 91.5)));
}

/// In an SVG, a round frame's shadow is one more picture, in the frame's group (#3458).
#[test]
fn a_frames_shadow_is_a_picture_in_its_svg_group() {
    let svg = |shadow: bool| {
        let mut l = frame_layout(Coord::new(0.0, 0.0), FrameShape::Circle, NO_BORDER, 80.0);
        let frame = l.first_frame().unwrap();
        l.element_mut(frame).unwrap().shadow = shadow.then(rustgis_map::layout::Shadow::default);
        let map = area_map(vec![vec![square((0.0, 0.0), 1.0)]]);
        let s = crate::svg::layout_svg(&l, &mut [map], 96.0, &PageInfo::default()).unwrap().0;
        s[s.find(&format!("id=\"element-{frame}\"")).unwrap()..].to_string()
    };
    let (plain, cast) = (svg(false), svg(true));
    assert_eq!(cast.matches("<image").count(), plain.matches("<image").count() + 1);
}

/// A polygon frame's thick border casts its shadow out to the tip of a sharp corner's miter, which
/// reaches past where a square corner's would (#3458).
#[test]
fn a_polygon_frames_sharp_border_corner_casts_its_shadow() {
    let mut l = frame_layout(Coord::new(0.0, 0.0), FrameShape::Polygon(vec![(0.5, 0.0), (0.77, 1.0), (0.23, 1.0)]), NO_BORDER, 80.0);
    let frame = l.first_frame().unwrap();
    let e = l.element_mut(frame).unwrap();
    e.y = 30.0;
    if let ElementKind::MapFrame { border_color, border_width, .. } = &mut e.kind {
        (*border_color, *border_width) = (Rgba::rgb(0, 0, 0), 20.0);
    }
    e.shadow = Some(rustgis_map::layout::Shadow { dx: 0.0, dy: 0.0, blur: 0.0, color: Rgba::rgb(0, 0, 0), opacity: 1.0 });
    let maps = [area_map(vec![vec![square((0.0, 0.0), 1.0)]])];
    let k = 96.0 / 25.4;
    let page = tiny_skia::IntRect::from_xywh(0, 0, (100.0 * k) as u32, (130.0 * k) as u32).unwrap();
    let crate::shadow::Cast::Shadow { pixmap, x, y } = element_shadow((&l, &maps), l.element(frame).unwrap(), k, (page, k)) else {
        panic!("no shadow")
    };
    // The top corner is at (50, 30) mm; its miter, half the 20-point width over the sine of half its
    // 30° angle, about 38 points (10 mm), reaches up to about 20 mm. At 23 mm the border still covers
    // the middle, past the 3.7 mm a square corner's miter reaches.
    let (cx, cy) = ((50.0 * k).round() as i32 - x, (23.0 * k).round() as i32 - y);
    let alpha = u32::try_from(cx)
        .ok()
        .zip(u32::try_from(cy).ok())
        .filter(|(c, r)| *c < pixmap.width() && *r < pixmap.height())
        .and_then(|(c, r)| pixmap.pixel(c, r))
        .map_or(0, |p| p.alpha());
    assert!(alpha > 200, "the shadow at {cx}, {cy} of a {} × {} picture: {alpha}", pixmap.width(), pixmap.height());
}

/// Above 300 dpi (recorded output, where `sk < k`), a map frame's shadow rounds its origin on the
/// page's `k` pixel grid before scaling to `sk`, matching `draw_page`: two frames whose `x` both
/// round to the same 600-dpi page pixel cast identical zero-offset shadows (#3458).
#[test]
fn a_frames_shadow_origin_rounds_on_the_page_grid_above_300_dpi() {
    let k = 600.0 / 25.4;
    let sk = SHADOW_RECORDED_K;
    let page = tiny_skia::IntRect::from_xywh(0, 0, (100.0 * k) as u32, (100.0 * k) as u32).unwrap();
    let maps = [area_map(vec![vec![square((0.0, 0.0), 1.0)]])];
    let cast_at = |x_px: f64| {
        let mut l = frame_layout(Coord::new(0.0, 0.0), FrameShape::Rectangle, NO_BORDER, 40.0);
        let frame = l.first_frame().unwrap();
        let e = l.element_mut(frame).unwrap();
        e.x = x_px / k;
        e.y = 100.0 / k;
        e.w = 40.0;
        e.shadow = Some(rustgis_map::layout::Shadow { dx: 0.0, dy: 0.0, blur: 0.0, color: Rgba::rgb(0, 0, 0), opacity: 1.0 });
        let crate::shadow::Cast::Shadow { pixmap, x, y } = element_shadow((&l, &maps), l.element(frame).unwrap(), sk, (page, k)) else {
            panic!("no shadow")
        };
        (x, y, pixmap)
    };
    // Both 100.8 and 101.2 round to page pixel 101 at 600 dpi (50.5 at 300 dpi). Rounding on `sk`
    // would send 50.4 to 50 and 50.6 to 51, two page pixels apart.
    let (x1, y1, p1) = cast_at(100.8);
    let (x2, y2, p2) = cast_at(101.2);
    assert_eq!((x1, y1), (x2, y2));
    assert_eq!(p1.data(), p2.data());
}

/// Above 300 dpi (`sk < k`), a sub-pixel frame's shadow clamps its size to a whole page pixel (`k`),
/// not a whole shadow pixel (`sk`), as `draw_page` draws it (#5277).
#[test]
fn a_subpixel_frames_shadow_size_clamps_to_a_page_pixel_above_300_dpi() {
    let k = 600.0 / 25.4;
    let sk = SHADOW_RECORDED_K;
    let page = tiny_skia::IntRect::from_xywh(0, 0, (40.0 * k) as u32, (30.0 * k) as u32).unwrap();
    let maps = [area_map(vec![vec![square((0.0, 0.0), 1.0)]])];
    let mut l = frame_layout(Coord::new(0.0, 0.0), FrameShape::Rectangle, NO_BORDER, 10.0);
    let frame = l.first_frame().unwrap();
    let e = l.element_mut(frame).unwrap();
    e.x = 10.0 / k;
    e.y = 10.0 / k;
    e.w = 0.02;
    e.shadow = Some(rustgis_map::layout::Shadow { dx: 0.0, dy: 0.0, blur: 0.0, color: Rgba::rgb(0, 0, 0), opacity: 1.0 });
    let cast = element_shadow((&l, &maps), l.element(frame).unwrap(), sk, (page, k));
    // At 600 dpi the frame starts at page pixel 10 and spans one page pixel, 0.5 sk pixels from
    // sk pixel 5: half coverage, where a whole sk pixel would be opaque.
    let alpha = super::shadow_alpha(&cast, (5, 10));
    assert!((80..=180).contains(&alpha), "sub-pixel frame shadow alpha: {alpha}");
}
