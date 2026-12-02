//! The numbers on a map frame's extent indicators (#3394).

use ab_glyph::Font;
use serde_json::json;

use super::*;
use crate::vector::Item;

const COLORS: [[u8; 4]; 3] = [[255, 0, 255, 255], [0, 160, 160, 255], [200, 120, 0, 255]];
/// The overview's box on the page (x, y, w, h in mm).
const OVERVIEW_MM: (f64, f64, f64, f64) = (10.0, 10.0, 80.0, 60.0);
const SCALE: f64 = 2e8;
/// Recovering a centre from a glyph run and page transform rounds at f32 precision. One
/// thousandth of a page pixel allows that round-off, but not a different placement.
const SAME_CENTRE: f32 = 0.001;

/// A page with an overview of the map "Over" outlining one frame of the map "m" per centre in
/// `centers` (longitude, latitude), numbered when `numbered`; only the overview is drawn.
fn page(centers: &[(f64, f64)], numbered: bool, colors: &[[u8; 4]]) -> Layout {
    page_at(&centers.iter().map(|&c| (c, 100_000_000.0)).collect::<Vec<_>>(), numbered, colors)
}

/// [`page`] with each outlined frame's scale given too.
fn page_at(frames: &[((f64, f64), f64)], numbered: bool, colors: &[[u8; 4]]) -> Layout {
    let mut l = Layout::new("Layout", 100.0, 100.0);
    let of: Vec<u32> = frames
        .iter()
        .map(|&((x, y), scale)| {
            let kind = json!({"MapFrame": {"map": "m", "center": {"x": x, "y": y}, "scale": scale}});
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
/// and its horizontal centre and baseline on the page, in pixels at 96 dpi (layout points).
fn written(l: &Layout, over: Map, colors: &[[u8; 4]]) -> Vec<(String, [u8; 4], (f32, f32))> {
    written_from(l, [Map::new("m"), over], colors)
}

/// [`written`] with the map the outlined frames show given too.
fn written_from(l: &Layout, mut maps: [Map; 2], colors: &[[u8; 4]]) -> Vec<(String, [u8; 4], (f32, f32))> {
    /// Find number runs through nested page transforms, measuring horizontal text centres
    /// rather than font-dependent pen starts; exclude the halo's duplicate glyphs.
    fn walk(items: &[Item], at: Transform, colors: &[[u8; 4]], out: &mut Vec<(String, [u8; 4], (f32, f32))>) {
        for item in items {
            match item {
                Item::Group(g) => walk(&g.items, at.pre_concat(g.transform), colors, out),
                Item::Glyphs(run) if run.halo.is_none() => {
                    let c = run.color.to_color_u8();
                    let rgba = [c.red(), c.green(), c.blue(), c.alpha()];
                    if colors.contains(&rgba) {
                        // Different digits need not have the same advance (notably in Windows'
                        // default font). Their pen starts differ even when their centres coincide.
                        let last = run.glyphs.last().unwrap();
                        let width = last.x + run.font.h_advance_unscaled(last.id) * run.size / run.font.units_per_em().unwrap();
                        let mut p = tiny_skia::Point::from_xy(width / 2.0, 0.0);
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

/// The number's horizontal centre is at the outline's centre, its baseline a little below it.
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

/// Numbers on one point (outlines with one centre) are set apart in a row centred there, in list
/// order, each in its outline's colour, so every outline keeps a number that can be told apart
/// (#3528).
#[test]
fn outlines_with_one_centre_are_numbered_side_by_side() {
    let l = page_at(&[((0.0, 0.0), 2e7), ((0.0, 0.0), 5e7)], true, &COLORS);
    let drawn = written(&l, Map::new("Over"), &COLORS);
    assert_eq!(said(&drawn), [("1", COLORS[0]), ("2", COLORS[1])]);
    let (a, b) = (drawn[0].2, drawn[1].2);
    assert!(b.0 - a.0 >= 10.0 && b.0 - a.0 <= 30.0 && (a.1 - b.1).abs() < 0.5, "{a:?} {b:?}");
    let middle = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    assert!(centred(middle, on_page(0.0, 0.0), 8.0), "the row is centred on {:?}, not {middle:?}", on_page(0.0, 0.0));
}

#[test]
fn three_outlines_with_one_centre_are_three_numbers_in_a_row() {
    let l = page_at(&[((0.0, 0.0), 2e7), ((0.0, 0.0), 5e7), ((0.0, 0.0), 8e7)], true, &COLORS);
    let drawn = written(&l, Map::new("Over"), &COLORS);
    assert_eq!(said(&drawn), [("1", COLORS[0]), ("2", COLORS[1]), ("3", COLORS[2])]);
    let step = drawn[1].2.0 - drawn[0].2.0;
    assert!(step >= 10.0 && (drawn[2].2.0 - drawn[1].2.0 - step).abs() < 0.5, "{drawn:?}");
    assert!(centred(drawn[1].2, on_page(0.0, 0.0), 8.0), "{drawn:?}");
}

/// Outlines of the same size and centre are one outline twice: their numbers are apart too.
#[test]
fn outlines_the_same_size_with_one_centre_are_numbered_apart() {
    let l = page_at(&[((0.0, 0.0), 5e7), ((0.0, 0.0), 5e7)], true, &COLORS);
    let drawn = written(&l, Map::new("Over"), &COLORS);
    assert_eq!(said(&drawn), [("1", COLORS[0]), ("2", COLORS[1])]);
    assert!(drawn[1].2.0 - drawn[0].2.0 >= 10.0, "{drawn:?}");
}

/// Only the numbers that fall on one another move: another outline keeps its own centre.
#[test]
fn an_outline_away_from_a_shared_centre_keeps_its_number_where_it_was() {
    let l = page_at(&[((0.0, 0.0), 2e7), ((0.0, 0.0), 5e7), ((35.0, -10.0), 1e8)], true, &COLORS);
    let drawn = written(&l, Map::new("Over"), &COLORS);
    assert_eq!(said(&drawn), [("1", COLORS[0]), ("2", COLORS[1]), ("3", COLORS[2])]);
    assert!(centred(drawn[2].2, on_page(35.0, -10.0), 8.0), "{drawn:?}");
}

/// A clear outline draws no number, so it takes no place in the row either.
#[test]
fn a_clear_outline_with_the_same_centre_takes_no_place_in_the_row() {
    let colors = [COLORS[0], [0, 0, 0, 0], COLORS[2]];
    let l = page_at(&[((0.0, 0.0), 2e7), ((0.0, 0.0), 5e7), ((0.0, 0.0), 8e7)], true, &colors);
    let drawn = written(&l, Map::new("Over"), &colors);
    assert_eq!(said(&drawn), [("1", colors[0]), ("3", colors[2])]);
    let middle = (drawn[0].2.0 + drawn[1].2.0) / 2.0;
    assert!(drawn[1].2.0 - drawn[0].2.0 >= 10.0 && (middle - on_page(0.0, 0.0).0).abs() < 8.0, "{drawn:?}");
}

/// A row never costs a number its place: on a frame too narrow for the row, the group keeps its
/// places and each number is drawn at the one centre.
#[test]
fn a_row_too_wide_for_the_frame_keeps_each_number_at_its_centre() {
    // A frame narrower than the row: each number's own centre is on it, the row's places are not.
    let mut l = page_at(&[((0.0, 0.0), 2e7), ((0.0, 0.0), 5e7)], true, &COLORS);
    let overview = l.elements.last_mut().unwrap();
    overview.w = 3.0;
    let drawn = written(&l, Map::new("Over"), &COLORS);
    assert_eq!(said(&drawn), [("1", COLORS[0]), ("2", COLORS[1])]);
    assert!(centred(drawn[0].2, drawn[1].2, SAME_CENTRE), "both stay at the one centre: {drawn:?}");
}

/// A row that doesn't fit the frame whole isn't used: three outlines with one centre on a frame too
/// narrow for it keep one place, not a middle number in the row's middle with the others on it.
#[test]
fn a_row_too_wide_for_the_frame_is_not_used_by_halves() {
    let mut l = page_at(&[((0.0, 0.0), 2e7), ((0.0, 0.0), 5e7), ((0.0, 0.0), 8e7)], true, &COLORS);
    l.elements.last_mut().unwrap().w = 3.0;
    let drawn = written(&l, Map::new("Over"), &COLORS);
    assert_eq!(drawn.len(), 3, "{drawn:?}");
    assert!(drawn.iter().all(|d| centred(d.2, drawn[0].2, SAME_CENTRE)), "all at the one centre, as without the row: {drawn:?}");
}

/// Numbers linked by a chain of near pairs are one row, not the ones near the first alone.
#[test]
fn numbers_in_a_chain_of_near_places_are_one_row() {
    let size = 13.3;
    let chain = [(100.0, 50.0), (100.0 + 0.9 * size, 50.0), (100.0 + 1.8 * size, 50.0)];
    let apart = set_apart(&chain, size, |_| true);
    assert!(apart.windows(2).all(|w| w[1].0 - w[0].0 >= size), "{apart:?}");
    // Places far from one another keep theirs.
    let far = [(10.0, 10.0), (200.0, 10.0)];
    assert_eq!(set_apart(&far, size, |_| true), far);
    // A row that doesn't fit leaves the group where it was.
    assert_eq!(set_apart(&chain, size, |at| at.0 >= 100.0 && at.0 <= 101.0), chain);
}

/// A number well away from a group keeps its place beside the group's row.
#[test]
fn a_number_far_from_a_group_keeps_its_place_beside_its_row() {
    let size = 13.3;
    let away = [(100.0, 50.0), (100.0, 50.0), (300.0, 50.0)];
    let apart = set_apart(&away, size, |_| true);
    assert!(apart[1].0 - apart[0].0 >= size && apart[2] == away[2], "{apart:?}");
}

/// A number whose own centre is off the frame takes no place in the row of the others.
#[test]
fn a_number_with_its_centre_off_the_frame_takes_no_place_in_the_row() {
    // The overview shows about 72° either side; the third outline's centre (80°) is off it.
    let l = page_at(&[((0.0, 0.0), 2e7), ((0.0, 0.0), 5e7), ((80.0, 0.0), 8e7)], true, &COLORS);
    let drawn = written(&l, Map::new("Over"), &COLORS);
    assert_eq!(said(&drawn), [("1", COLORS[0]), ("2", COLORS[1])]);
    let middle = (drawn[0].2.0 + drawn[1].2.0) / 2.0;
    assert!(drawn[1].2.0 - drawn[0].2.0 >= 10.0 && (middle - on_page(0.0, 0.0).0).abs() < 8.0, "{drawn:?}");
}

/// A row isn't laid on a row laid before it: two pairs 2 sizes apart would meet at 1.35 sizes. The
/// first pair is spread; the second, which would land on it, keeps its place, as before the rows.
#[test]
fn a_row_is_not_laid_on_another_row() {
    let size = 13.3;
    let places = [(100.0, 50.0), (100.0, 50.0), (100.0 + 2.0 * size, 50.0), (100.0 + 2.0 * size, 50.0)];
    let apart = set_apart(&places, size, |_| true);
    assert!(apart[1].0 - apart[0].0 >= size, "the first pair is a row: {apart:?}");
    for (a, b) in [(0, 2), (0, 3), (1, 2), (1, 3)] {
        assert!((apart[a].0 - apart[b].0).abs() >= size, "numbers of two groups within a size of each other: {apart:?}");
    }
}

/// The row is checked against a shaped frame's mask: two outlines with one centre a little inside a
/// circle's edge would have their row's outer place outside it, so the group keeps its place.
#[test]
fn a_row_reaching_past_a_shaped_frames_edge_is_not_used() {
    // The circle's edge is at about 30 mm: 52° east is some 29 mm out, and a row is 4 mm wide.
    let mut l = page_at(&[((52.0, 0.0), 2e7), ((52.0, 0.0), 5e7)], true, &COLORS);
    let drawn = written(&l, Map::new("Over"), &COLORS);
    assert!(drawn[1].2.0 - drawn[0].2.0 >= 10.0, "on the rectangle the row is used: {drawn:?}");
    if let Some(ElementKind::MapFrame { shape, .. }) = l.elements.last_mut().map(|e| &mut e.kind) {
        *shape = FrameShape::Circle;
    }
    let drawn = written(&l, Map::new("Over"), &COLORS);
    assert_eq!(said(&drawn), [("1", COLORS[0]), ("2", COLORS[1])]);
    assert!(centred(drawn[0].2, drawn[1].2, SAME_CENTRE), "on the circle the row doesn't fit: {drawn:?}");
}

/// A number a row would land on joins the row instead of stopping it: two coincident outlines and a
/// third about one size away are three numbers in a row.
#[test]
fn a_number_near_a_group_joins_its_row() {
    let size = 13.3;
    let places = [(100.0, 50.0), (100.0, 50.0), (100.0 + size, 50.0)];
    let apart = set_apart(&places, size, |_| true);
    let mut xs: Vec<f32> = apart.iter().map(|p| p.0).collect();
    xs.sort_by(f32::total_cmp);
    assert!(xs.windows(2).all(|w| w[1] - w[0] >= size), "{apart:?}");
    // A row that then doesn't fit leaves all three where they were.
    assert_eq!(set_apart(&places, size, |at| at.0 < 100.0 + size), places);
}

/// A row is checked with its numbers' width: one whose centre is on the frame with its glyphs past
/// the edge isn't used, the numbers staying at the one centre.
#[test]
fn a_row_whose_numbers_would_be_clipped_at_the_frames_edge_is_not_used() {
    // 67° west is about 10 px from the overview's left edge: the two centres of a row are 1 and 19.
    let l = page_at(&[((-67.0, 0.0), 2e7), ((-67.0, 0.0), 5e7)], true, &COLORS);
    let drawn = written(&l, Map::new("Over"), &COLORS);
    assert_eq!(said(&drawn), [("1", COLORS[0]), ("2", COLORS[1])]);
    assert!(centred(drawn[0].2, drawn[1].2, SAME_CENTRE), "both stay at the one centre: {drawn:?}");
}
