//! The numbers on a map frame's extent indicators (#3394).

use serde_json::json;

use super::*;
use crate::vector::Item;

const COLORS: [[u8; 4]; 3] = [[255, 0, 255, 255], [0, 160, 160, 255], [200, 120, 0, 255]];
/// The overview's box on the page (x, y, w, h in mm).
const OVERVIEW_MM: (f64, f64, f64, f64) = (10.0, 10.0, 80.0, 60.0);
const SCALE: f64 = 2e8;

/// A page with an overview of the map "Over" outlining one frame of the map "m" per centre in
/// `centers` (longitude, latitude), numbered when `numbered`; only the overview is drawn.
fn page(centers: &[(f64, f64)], numbered: bool, colors: &[[u8; 4]]) -> Layout {
    let mut l = Layout::new("Layout", 100.0, 100.0);
    let of: Vec<u32> = centers
        .iter()
        .map(|&(x, y)| {
            let kind = json!({"MapFrame": {"map": "m", "center": {"x": x, "y": y}, "scale": 100_000_000}});
            let id = l.add("Detail", (60.0, 75.0, 30.0, 20.0), serde_json::from_value(kind).unwrap());
            l.elements.iter_mut().filter(|e| e.id == id).for_each(|e| e.visible = false);
            id
        })
        .collect();
    let more: Vec<_> = of.iter().zip(colors).skip(1).map(|(of, c)| json!({"of": of, "color": c})).collect();
    let kind = json!({"MapFrame": {"map": "Over", "center": {"x": 0, "y": 0}, "scale": SCALE,
        "extent_of": of.first(), "extent_color": colors[0], "more_extents": more, "extent_numbers": numbered}});
    l.add("Overview", OVERVIEW_MM, serde_json::from_value(kind).unwrap());
    l
}

/// The text drawn in one of `colors` (not its halo), in the order drawn: what it says, its colour
/// and where its pen starts on the page, in pixels at 96 dpi (layout points).
fn written(l: &Layout, over: Map, colors: &[[u8; 4]]) -> Vec<(String, [u8; 4], (f32, f32))> {
    written_from(l, [Map::new("m"), over], colors)
}

/// [`written`] with the map the outlined frames show given too.
fn written_from(l: &Layout, mut maps: [Map; 2], colors: &[[u8; 4]]) -> Vec<(String, [u8; 4], (f32, f32))> {
    fn walk(items: &[Item], at: Transform, colors: &[[u8; 4]], out: &mut Vec<(String, [u8; 4], (f32, f32))>) {
        for item in items {
            match item {
                Item::Group(g) => walk(&g.items, at.pre_concat(g.transform), colors, out),
                Item::Glyphs(run) if run.halo.is_none() => {
                    let c = run.color.to_color_u8();
                    let rgba = [c.red(), c.green(), c.blue(), c.alpha()];
                    if colors.contains(&rgba) {
                        let mut p = tiny_skia::Point::zero();
                        at.pre_concat(run.transform).map_point(&mut p);
                        out.push((run.glyphs.iter().map(|g| g.ch).collect(), rgba, (p.x, p.y)));
                    }
                }
                _ => {}
            }
        }
    }
    let (drawing, pictured) = render_drawing(l, &mut maps, 96.0, &PageInfo::default()).unwrap();
    assert!(pictured.is_empty() && !drawing.overflowed());
    let (_, _, items) = drawing.finish();
    let mut out = Vec::new();
    walk(&items, Transform::identity(), colors, &mut out);
    out
}

fn said(drawn: &[(String, [u8; 4], (f32, f32))]) -> Vec<(&str, [u8; 4])> {
    drawn.iter().map(|d| (d.0.as_str(), d.1)).collect()
}

/// Where the flat overview shows (`lon`, `lat`), in pixels on the page.
fn on_page(lon: f64, lat: f64) -> (f32, f32) {
    let map = Map::new("Over");
    let (x, y, w, h) = OVERVIEW_MM;
    let camera = rustgis_map::layout::frame_camera(&map, Coord::new(0.0, 0.0), SCALE, 0.0, 0.0);
    let at = camera.try_to_screen(map.to_map(Coord::new(lon, lat)).unwrap(), w * PT_PER_MM, h * PT_PER_MM).unwrap();
    ((x * PT_PER_MM + at.0) as f32, (y * PT_PER_MM + at.1) as f32)
}

/// A digit's pen starts half its width left of the centre, on a baseline below it.
fn centred(drawn: (f32, f32), centre: (f32, f32), within: f32) -> bool {
    (drawn.0 - centre.0).abs() < within && (drawn.1 - centre.1).abs() < within
}

const THREE: [(f64, f64); 3] = [(-35.0, 0.0), (0.0, 20.0), (35.0, -10.0)];

#[test]
fn each_outline_is_numbered_at_its_centre_in_list_order() {
    let drawn = written(&page(&THREE, true, &COLORS), Map::new("Over"), &COLORS);
    assert_eq!(said(&drawn), [("1", COLORS[0]), ("2", COLORS[1]), ("3", COLORS[2])]);
    for (d, (lon, lat)) in drawn.iter().zip(THREE) {
        let at = on_page(lon, lat);
        assert!(centred(d.2, at, 8.0), "{} starts at {:?}, its outline's centre is {at:?}", d.0, d.2);
    }
}

#[test]
fn a_single_outline_is_numbered_one() {
    let drawn = written(&page(&THREE[..1], true, &COLORS), Map::new("Over"), &COLORS);
    assert_eq!(said(&drawn), [("1", COLORS[0])]);
}

#[test]
fn outlines_are_not_numbered_unless_asked() {
    assert!(written(&page(&THREE, false, &COLORS), Map::new("Over"), &COLORS).is_empty());
}

#[test]
fn removing_an_outline_renumbers_the_ones_after_it() {
    let mut l = page(&THREE, true, &COLORS);
    let overview = &mut l.elements.last_mut().unwrap().kind;
    let mut list = overview.extent_indicators();
    list.remove(1);
    overview.set_extent_indicators(list);
    let drawn = written(&l, Map::new("Over"), &COLORS);
    assert_eq!(said(&drawn), [("1", COLORS[0]), ("2", COLORS[2])]);
    assert!(centred(drawn[1].2, on_page(35.0, -10.0), 8.0), "{drawn:?}");
}

#[test]
fn an_outline_centred_off_the_frame_has_no_number_and_the_others_keep_theirs() {
    // The overview shows about 72° either side: 80° is off it, its outline's west side still on.
    let drawn = written(&page(&[(-35.0, 0.0), (80.0, 0.0), (35.0, 0.0)], true, &COLORS), Map::new("Over"), &COLORS);
    assert_eq!(said(&drawn), [("1", COLORS[0]), ("3", COLORS[2])]);
}

#[test]
fn an_outline_in_a_clear_colour_has_no_number() {
    let colors = [[255, 0, 255, 0], COLORS[1]];
    let drawn = written(&page(&THREE[..2], true, &colors), Map::new("Over"), &colors);
    assert_eq!(said(&drawn), [("2", COLORS[1])]);
}

/// An outline cut at a world map's edge is in two pieces on opposite sides: its number goes with
/// the piece holding its centre, not in the middle of the map between them.
#[test]
fn an_outline_cut_at_the_maps_edge_is_numbered_on_the_side_of_its_centre() {
    const WORLD_SCALE: f64 = 5e8;
    let mut robinson = Map::new("Over");
    robinson.set_projection(rustgis_map::Projection::Custom("ESRI:54030".into()));
    for lon in [175.0, -175.0] {
        let mut l = page(&[(lon, 0.0)], true, &COLORS);
        if let Some(ElementKind::MapFrame { scale, .. }) = l.elements.last_mut().map(|e| &mut e.kind) {
            *scale = WORLD_SCALE;
        }
        let drawn = written(&l, robinson.clone(), &COLORS);
        assert_eq!(said(&drawn), [("1", COLORS[0])], "{lon}");
        let (x, y, w, h) = OVERVIEW_MM;
        let camera = rustgis_map::layout::frame_camera(&robinson, Coord::new(0.0, 0.0), WORLD_SCALE, 0.0, 0.0);
        let at = camera.try_to_screen(robinson.to_map(Coord::new(lon, 0.0)).unwrap(), w * PT_PER_MM, h * PT_PER_MM).unwrap();
        let centre = ((x * PT_PER_MM + at.0) as f32, (y * PT_PER_MM + at.1) as f32);
        assert!(centred(drawn[0].2, centre, 8.0), "{lon}: {drawn:?}, expected about {centre:?}");
    }
}

/// The leftmost and rightmost pixel columns of what is stroked in `color`.
fn stroked_columns(l: &Layout, mut maps: [Map; 2], color: [u8; 4]) -> (f32, f32) {
    fn walk(items: &[Item], at: Transform, color: [u8; 4], out: &mut (f32, f32)) {
        for item in items {
            match item {
                Item::Group(g) => walk(&g.items, at.pre_concat(g.transform), color, out),
                Item::Stroke { path, color: c, transform, .. } => {
                    let c = c.to_color_u8();
                    if [c.red(), c.green(), c.blue(), c.alpha()] == color
                        && let Some(p) = path.clone().transform(at.pre_concat(*transform))
                    {
                        *out = (out.0.min(p.bounds().left()), out.1.max(p.bounds().right()));
                    }
                }
                _ => {}
            }
        }
    }
    let (drawing, _) = render_drawing(l, &mut maps, 96.0, &PageInfo::default()).unwrap();
    let (_, _, items) = drawing.finish();
    let mut out = (f32::INFINITY, f32::NEG_INFINITY);
    walk(&items, Transform::identity(), color, &mut out);
    out
}

/// A globe frame's outline is moved a turn of longitude to sit by a flat overview's middle
/// (#2348): its number goes with it, not left a turn away.
#[test]
fn a_globe_frames_number_moves_a_turn_with_its_outline() {
    const WIDE: f64 = 6e8;
    let mut globe = Map::new("m");
    globe.set_projection(rustgis_map::Projection::Globe);
    // Tilted and turned east, the frame's middle is west of 180° and most of what it shows is
    // east of it.
    let mut l = page(&[(179.0, 0.0)], true, &COLORS);
    if let Some(ElementKind::MapFrame { bearing, pitch, .. }) = l.elements.first_mut().map(|e| &mut e.kind) {
        (*bearing, *pitch) = (90.0, 60.0);
    }
    if let Some(ElementKind::MapFrame { scale, .. }) = l.elements.last_mut().map(|e| &mut e.kind) {
        *scale = WIDE;
    }
    // The overview's middle by the frame, and far enough west that the outline moves a turn.
    for over_lon in [0.0, -100.0] {
        if let Some(ElementKind::MapFrame { center, .. }) = l.elements.last_mut().map(|e| &mut e.kind) {
            *center = Coord::new(over_lon, 0.0);
        }
        let drawn = written_from(&l, [globe.clone(), Map::new("Over")], &COLORS);
        assert_eq!(said(&drawn), [("1", COLORS[0])], "{over_lon}");
        let (left, right) = stroked_columns(&l, [globe.clone(), Map::new("Over")], COLORS[0]);
        let x = drawn[0].2.0;
        assert!(left - 8.0 < x && x < right + 8.0, "{over_lon}: the number at {x}, its outline from {left} to {right}");
    }
}

/// An outline round a pole runs a whole turn and is not moved: nor is its number, whatever the
/// overview's middle.
#[test]
fn a_number_round_a_pole_stays_where_its_outline_is_cut() {
    const WIDE: f64 = 6e8;
    let mut globe = Map::new("m");
    globe.set_projection(rustgis_map::Projection::Globe);
    let mut l = page(&[(-60.0, 82.0)], true, &COLORS);
    if let Some(ElementKind::MapFrame { center, scale, .. }) = l.elements.last_mut().map(|e| &mut e.kind) {
        (*center, *scale) = (Coord::new(150.0, 0.0), WIDE);
    }
    let drawn = written_from(&l, [globe, Map::new("Over")], &COLORS);
    assert_eq!(said(&drawn), [("1", COLORS[0])]);
    let over = Map::new("Over");
    let (x, y, w, h) = OVERVIEW_MM;
    let camera = rustgis_map::layout::frame_camera(&over, Coord::new(150.0, 0.0), WIDE, 0.0, 0.0);
    let at = camera.try_to_screen(over.to_map(Coord::new(-60.0, 82.0)).unwrap(), w * PT_PER_MM, h * PT_PER_MM).unwrap();
    let centre = ((x * PT_PER_MM + at.0) as f32, (y * PT_PER_MM + at.1) as f32);
    assert!(centred(drawn[0].2, centre, 8.0), "{drawn:?}, expected about {centre:?}");
}

/// A frame showing the whole globe has no outline, and so no number.
#[test]
fn a_frame_with_no_outline_has_no_number() {
    let mut globe = Map::new("m");
    globe.set_projection(rustgis_map::Projection::Globe);
    let mut l = page(&[(0.0, 0.0)], true, &COLORS);
    if let Some(ElementKind::MapFrame { scale, .. }) = l.elements.first_mut().map(|e| &mut e.kind) {
        *scale = 2e9;
    }
    assert!(written_from(&l, [globe, Map::new("Over")], &COLORS).is_empty());
}

/// On a shaped overview a middle inside its box but outside its shape is off the overview: no
/// number, whole or cut.
#[test]
fn an_outline_centred_off_a_shaped_overview_has_no_number() {
    // In the box's top right corner of the triangle and the ellipse, and just past the circle.
    let triangle = FrameShape::Polygon(vec![(0.5, 0.0), (1.0, 1.0), (0.0, 1.0)]);
    for (shape, off) in [(FrameShape::Circle, (55.0, 0.0)), (FrameShape::Ellipse, (55.0, 41.0)), (triangle, (55.0, 30.0))] {
        let mut l = page(&[(0.0, 0.0), off], true, &COLORS);
        assert_eq!(written(&l, Map::new("Over"), &COLORS).len(), 2, "{shape:?}: both are inside the box");
        if let Some(ElementKind::MapFrame { shape: of_frame, .. }) = l.elements.last_mut().map(|e| &mut e.kind) {
            *of_frame = shape.clone();
        }
        assert_eq!(said(&written(&l, Map::new("Over"), &COLORS)), [("1", COLORS[0])], "{shape:?}");
    }
}

/// A centre far off the frame, as a hostile file can put it, is off it: the mask is not read
/// there, where its index would not fit.
#[test]
fn a_place_far_off_a_shaped_frame_is_off_it() {
    let mut mask = Mask::new(8, 8).unwrap();
    mask.data_mut().fill(255);
    assert!(on_frame(Some(&mask), (8, 8), (4.0, 4.0)));
    for at in [(0.0, 1e30), (1e30, 0.0), (-1.0, 4.0), (4.0, 8.0), (f32::NAN, 4.0)] {
        assert!(!on_frame(Some(&mask), (8, 8), at), "{at:?}");
        assert!(!on_frame(None, (8, 8), at), "{at:?}");
    }
}

/// A globe frame is drawn as pixels, so its number is found as what numbering changes.
#[test]
fn a_globe_overview_numbers_the_outline_where_the_globe_shows_it() {
    let mut globe = Map::new("Over");
    globe.set_projection(rustgis_map::Projection::Globe);
    let draw = |numbered| {
        let mut maps = [Map::new("m"), globe.clone()];
        render(&page(&[(30.0, 25.0)], numbered, &COLORS), &mut maps, 96.0, &PageInfo::default()).unwrap()
    };
    let (plain, numbered) = (draw(false), draw(true));
    let changed: Vec<(f32, f32)> = plain
        .pixels()
        .iter()
        .zip(numbered.pixels())
        .enumerate()
        .filter(|(_, (a, b))| a != b)
        .map(|(at, _)| ((at as u32 % plain.width()) as f32, (at as u32 / plain.width()) as f32))
        .collect();
    assert!(!changed.is_empty(), "no number drawn");
    let (x, y, w, h) = OVERVIEW_MM;
    let camera = rustgis_map::layout::frame_camera(&globe, Coord::new(0.0, 0.0), SCALE, 0.0, 0.0);
    let at = rustgis_map::globe::Globe::new(&camera, w * PT_PER_MM, h * PT_PER_MM).forward(Coord::new(30.0, 25.0)).unwrap();
    let centre = ((x * PT_PER_MM + at.0) as f32, (y * PT_PER_MM + at.1) as f32);
    assert!(changed.iter().all(|&p| centred(p, centre, 14.0)), "{changed:?}, expected about {centre:?}");
}
