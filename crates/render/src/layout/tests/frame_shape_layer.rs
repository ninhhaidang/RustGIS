//! A map frame shaped by a layer's polygons (#3457): cut to them as they lie on it, its border
//! along them, and drawn as its rectangle, with the reason said, when they can't shape it.

use super::*;
use rustgis_data::loss::LossCode;
use rustgis_data::{Dataset, Field, FieldType, Geometry, Value};
use rustgis_map::layout::{FRAME_BORDER_COLOR, INDICATOR_COLOR, INDICATOR_WIDTH};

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
fn page(map: Map, center: Coord, shape: FrameShape, (border_color, border_width): (Rgba, f64)) -> Pixmap {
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
        border_color,
        border_width,
        bearing: 0.0,
        pitch: 0.0,
    };
    l.add("Massif", (10.0, 10.0, 80.0, 80.0), frame);
    render(&l, &mut [map], 96.0, &PageInfo::default()).unwrap()
}

/// Whether the page is red at `(x, y)` mm: no map there.
fn red_at(pm: &Pixmap, (x, y): (f64, f64)) -> bool {
    let (r, g, b) = rgb(pm, (x * PT_PER_MM) as u32, (y * PT_PER_MM) as u32);
    r > 200 && g < 60 && b < 60
}

fn shaped(filter: Option<&str>) -> FrameShape {
    FrameShape::Layer { layer: "Area".into(), filter: filter.map(str::to_string) }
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
    let named = |layer: &str, filter: Option<&str>| FrameShape::Layer { layer: layer.into(), filter: filter.map(str::to_string) };
    for (map, center, shape, why) in [
        (one(), centre, named("Nowhere", None), "the frame's map has no layer named 'Nowhere'"),
        (one(), centre, named("Points", None), "'Points' isn't a polygon layer"),
        (one(), centre, named("Area", Some("n = 99")), "the filter picks no polygon of 'Area' with an area"),
        (one(), centre, named("Area", Some("n === ")), "the filter on 'Area' doesn't read"),
        (one(), Coord::new(60.0, 0.0), named("Area", None), "the polygons of 'Area' it takes lie wholly outside the frame"),
        (bent(), centre, named("Area", None), "the polygons of 'Area' it takes lie wholly outside the frame"),
        (holed(), centre, named("Area", None), "the polygons of 'Area' it takes lie wholly outside the frame"),
        (globe, centre, named("Area", None), "a frame on a globe isn't shaped by polygons yet"),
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

/// Polygons thinned away from the shape (a strip some 1100 m by 5 m beside a square) are said at
/// each draw, with their code, as a project opened or a layout exported draws them; polygons
/// that lose nothing say nothing (#3457).
#[test]
fn a_frame_shape_thinned_from_its_polygons_is_said_when_drawn() {
    let strip = [(20.0, 0.0), (20.01, 0.0), (20.01, 0.00005), (20.0, 0.00005), (20.0, 0.0)];
    let strip = strip.iter().map(|&(x, y)| Coord::new(x, y)).collect();
    let thinned = |polygons| {
        crate::approximations::take();
        page(area_map(polygons), Coord::new(0.0, 0.0), shaped(None), NO_BORDER);
        crate::approximations::take()
            .into_iter()
            .filter(|s| s.loss == Some(LossCode::ApproximatedFrameShape))
            .map(|s| s.text)
            .collect::<Vec<_>>()
    };
    let said = thinned(vec![vec![square((0.0, 0.0), 1.0)], vec![strip]]);
    assert!(said.len() == 1 && said[0].contains("Massif (2): 1 ring(s) of 'Area' were left out of the map frame"), "{said:?}");
    assert!(thinned(vec![vec![square((0.0, 0.0), 1.0)]]).is_empty());
}
