//! Moving and scaling a scan laid over the map (#5876): what a press on its box grabs, and the box a drag makes. The drag is
//! worked out on the screen, where the scan is seen, so it follows the pointer whatever the projection does to degrees; the
//! box `[west, south, east, north]` in degrees, as `raster.moveScan` takes it, is made from it when the button comes up.

use egui::{Pos2, Vec2};
use rustgis_engine::geom::{Coord, MAX_LAT};

/// A corner of the box, in the order of [`corners`]: south-west, south-east, north-east, north-west.
pub(crate) type Corner = usize;

/// What a press on the scan's box grabbed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Grab {
    /// The scan itself: the drag moves it.
    Body,
    /// A corner: the drag scales the box from the opposite corner, keeping its shape.
    Corner(Corner),
    /// The handle beyond the top edge (#5932): the drag turns the box about its centre.
    Turn,
}

/// How near a corner (in points) a press takes its handle rather than the scan.
pub(crate) const HANDLE: f32 = 10.0;

/// How far the turn handle stands beyond the middle of the top edge (points).
pub(crate) const STEM: f32 = 26.0;

/// The least a corner's diagonal may shrink to (points): a scale never takes the box to nothing.
const LEAST: f32 = 12.0;

/// The box's corners, south-west first and counter-clockwise.
pub(crate) fn corners(b: [f64; 4]) -> [Coord; 4] {
    let [w, s, e, n] = b;
    [Coord::new(w, s), Coord::new(e, s), Coord::new(e, n), Coord::new(w, n)]
}

/// The centre of a box drawn with `quad` as its corners: the middle of its south-west and north-east corners.
fn centre(quad: [Pos2; 4]) -> Pos2 {
    quad[0].lerp(quad[2], 0.5)
}

/// `quad` turned `turn` degrees clockwise on the screen (y down) about its centre (#5932).
pub(crate) fn turned(quad: [Pos2; 4], turn: f64) -> [Pos2; 4] {
    let c = centre(quad);
    let (sin, cos) = (turn as f32).to_radians().sin_cos();
    quad.map(|q| {
        let v = q - c;
        c + Vec2::new(v.x * cos - v.y * sin, v.x * sin + v.y * cos)
    })
}

/// `quad` as it was before it was turned `turn` degrees: the box in degrees is made from it.
pub(crate) fn unturned(quad: [Pos2; 4], turn: f64) -> [Pos2; 4] {
    turned(quad, -turn)
}

/// Where the turn handle stands for a box drawn as `quad`: [`STEM`] beyond the middle of its top edge, away from the centre.
/// `None` for a box with no size on the screen.
pub(crate) fn turn_handle(quad: [Pos2; 4]) -> Option<Pos2> {
    let top = quad[2].lerp(quad[3], 0.5);
    let out = top - centre(quad);
    (out.length() > f32::EPSILON && out.x.is_finite() && out.y.is_finite()).then(|| top + out.normalized() * STEM)
}

/// What a press at `at` grabs of a box drawn with `quad` as its corners on the screen (the order of [`corners`]): the turn
/// handle, else a corner within [`HANDLE`], else the scan when the press is inside the box, else nothing.
pub(crate) fn grab_at(quad: [Pos2; 4], at: Pos2) -> Option<Grab> {
    if turn_handle(quad).is_some_and(|h| h.distance(at) <= HANDLE) {
        return Some(Grab::Turn);
    }
    let near = quad.iter().enumerate().map(|(i, c)| (i, c.distance(at))).filter(|(_, d)| *d <= HANDLE).min_by(|a, b| a.1.total_cmp(&b.1));
    if let Some((i, _)) = near {
        return Some(Grab::Corner(i));
    }
    // Inside a convex quad: the press is on the same side of every edge.
    let side = |a: Pos2, b: Pos2| {
        let (e, p): (Vec2, Vec2) = (b - a, at - a);
        e.x * p.y - e.y * p.x
    };
    let signs: Vec<f32> = (0..4).map(|i| side(quad[i], quad[(i + 1) % 4])).collect();
    // A box with no area on the screen (all four corners at one place) holds no press.
    let inside = signs.iter().all(|s| *s >= 0.0) || signs.iter().all(|s| *s <= 0.0);
    (inside && signs.iter().any(|s| *s != 0.0)).then_some(Grab::Body)
}

/// The box on the screen a drag makes: `quad` is the box when the press landed at `from`, and `now` is where the pointer is.
/// A move carries it by the pointer's way. A corner scales it from the opposite corner, the box's shape kept, the corner
/// going where it was plus the way the pointer went since the press (so a press a few points off the corner scales nothing
/// until the pointer moves), along its diagonal and never nearer the anchor than [`LEAST`]. `None` for numbers that are no place.
pub(crate) fn dragged_quad(grab: Grab, quad: [Pos2; 4], from: Pos2, now: Pos2) -> Option<[Pos2; 4]> {
    if !quad.iter().chain([from, now].iter()).all(|p| p.x.is_finite() && p.y.is_finite()) {
        return None;
    }
    match grab {
        Grab::Body => {
            let by = now - from;
            Some(quad.map(|c| c + by))
        }
        // The turn handle moves nothing: [`dragged`] turns it.
        Grab::Turn => Some(quad),
        Grab::Corner(c) => {
            let anchor = *quad.get((c + 2) % 4)?;
            let diagonal = *quad.get(c)? - anchor;
            let length = diagonal.length();
            if length <= f32::EPSILON {
                return None;
            }
            // How far along the diagonal the corner has been taken, as a multiple of it.
            let taken = diagonal + (now - from);
            let k = (taken.dot(diagonal) / (length * length)).max(LEAST / length);
            Some(quad.map(|q| anchor + (q - anchor) * k))
        }
    }
}

/// The box on the screen, and the turn, a drag makes: `quad` is the box as drawn (turned by `turn` degrees) when the press landed
/// at `from`. A move or a scale is [`dragged_quad`] and keeps the turn. The handle turns the box about its centre by the angle the
/// pointer went round it since the press, added to `turn` and kept from 0 up to 360 and rounded to a hundredth; `snap` (Shift) takes the result to a
/// multiple of 15°. `None` for numbers that are no place, or a pointer or press on the centre.
pub(crate) fn dragged(grab: Grab, quad: [Pos2; 4], turn: f64, from: Pos2, now: Pos2, snap: bool) -> Option<([Pos2; 4], f64)> {
    if grab != Grab::Turn {
        return Some((dragged_quad(grab, quad, from, now)?, turn));
    }
    if !quad.iter().chain([from, now].iter()).all(|p| p.x.is_finite() && p.y.is_finite()) {
        return None;
    }
    let c = centre(quad);
    let (a, b) = (from - c, now - c);
    if a.length() <= f32::EPSILON || b.length() <= f32::EPSILON {
        return None;
    }
    let way = f64::from(b.y.atan2(b.x) - a.y.atan2(a.x)).to_degrees();
    // To a hundredth of a degree: the pointer's angle carries rounding no one asked for, and the angle is written to the project.
    let mut made = (((turn + way) * 100.0).round() / 100.0).rem_euclid(360.0);
    if snap {
        made = ((made / 15.0).round() * 15.0).rem_euclid(360.0);
    }
    Some((turned(quad, made - turn), made))
}

/// Whether two boxes in degrees are the same place: a box made from the screen and read back differs by rounding in the last
/// places, which a release with no move is not to write as a move.
pub(crate) fn same_box(a: [f64; 4], b: [f64; 4]) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-7)
}

/// The box in degrees of a quad on the screen (the order of [`corners`]): its south-west and north-east corners, taken to
/// longitude and latitude by `to_lonlat`. `None` when a corner has no place, or the box is no box: an east that isn't past
/// its west (a longitude across the antimeridian is taken past it), a north that isn't past its south, or a latitude beyond the
/// map's own limit (past it the box would be drawn at the limit, not where the pointer left it).
pub(crate) fn box_of(quad: [Pos2; 4], to_lonlat: impl Fn(Pos2) -> Option<Coord>) -> Option<[f64; 4]> {
    let (sw, ne) = (to_lonlat(quad[0])?, to_lonlat(quad[2])?);
    let mut east = ne.x;
    // The map is a world that repeats: a box across the antimeridian reads east below west.
    if east < sw.x {
        east += 360.0 * ((sw.x - east) / 360.0).ceil();
    }
    let b = [sw.x, sw.y, east, ne.y];
    (b.iter().all(|v| v.is_finite()) && b[0] < b[2] && b[1] < b[3] && b[1] >= -MAX_LAT && b[3] <= MAX_LAT).then_some(b)
}

/// Draws the scan's box with its four corner handles: white under a blue outline, thicker while a drag is making it.
pub(crate) fn paint(p: &egui::Painter, quad: [Pos2; 4], dragging: bool) {
    let blue = egui::Color32::from_rgb(0, 110, 220);
    let width = if dragging { 2.5 } else { 1.5 };
    let ring: Vec<Pos2> = quad.iter().chain(quad.first()).copied().collect();
    p.add(egui::Shape::line(ring.clone(), egui::Stroke::new(width + 2.0, egui::Color32::WHITE)));
    p.add(egui::Shape::line(ring, egui::Stroke::new(width, blue)));
    // The handle that turns it, on a stem off the top edge.
    if let Some(at) = turn_handle(quad) {
        let top = quad[2].lerp(quad[3], 0.5);
        p.line_segment([top, at], egui::Stroke::new(width + 2.0, egui::Color32::WHITE));
        p.line_segment([top, at], egui::Stroke::new(width, blue));
        p.circle_filled(at, 5.5, blue);
        p.circle_stroke(at, 5.5, egui::Stroke::new(1.5, egui::Color32::WHITE));
    }
    for c in quad {
        let handle = egui::Rect::from_center_size(c, Vec2::splat(9.0));
        p.rect_filled(handle, 1.0, blue);
        p.rect_stroke(handle, 1.0, egui::Stroke::new(1.5, egui::Color32::WHITE), egui::StrokeKind::Outside);
    }
}

/// A 4 × 4 PNG (base64) the tests add as a scan with no coordinates.
#[cfg(test)]
pub(crate) const TEST_SCAN_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAQAAAAECAIAAAAmkwkpAAAAKUlEQVR4nA3HMQEAAAzCMN56QliFIXDLlyQ0GBaS0mJZP1JR5md0ODYO7WQL0VzUdpAAAAAASUVORK5CYII=";

#[cfg(test)]
mod tests {
    use super::*;

    /// 200 × 100 on the screen, y down: south-west, south-east, north-east, north-west.
    const QUAD: [Pos2; 4] = [Pos2::new(100.0, 300.0), Pos2::new(300.0, 300.0), Pos2::new(300.0, 200.0), Pos2::new(100.0, 200.0)];

    fn close(a: [Pos2; 4], b: [Pos2; 4]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a.x - b.x).abs() < 1e-3 && (a.y - b.y).abs() < 1e-3)
    }

    /// #5876: a move carries the box by the pointer's way, every corner by the same.
    #[test]
    fn a_move_carries_every_corner_by_the_pointers_way() {
        let moved = dragged_quad(Grab::Body, QUAD, Pos2::new(150.0, 250.0), Pos2::new(170.0, 230.0)).unwrap();
        let by = Vec2::new(20.0, -20.0);
        assert!(close(moved, QUAD.map(|c| c + by)), "{moved:?}");
    }

    /// #5876: a corner scales from the opposite one, which stays; the shape is kept and the corner follows the diagonal.
    #[test]
    fn a_corner_scales_from_the_opposite_one_and_keeps_the_shape() {
        // North-east corner pulled out along its diagonal to twice: the south-west corner stays.
        let ne = dragged_quad(Grab::Corner(2), QUAD, QUAD[2], Pos2::new(500.0, 100.0)).unwrap();
        assert!(close(ne, [Pos2::new(100.0, 300.0), Pos2::new(500.0, 300.0), Pos2::new(500.0, 100.0), Pos2::new(100.0, 100.0)]), "{ne:?}");
        // South-west corner pulled in: the north-east corner stays.
        let sw = dragged_quad(Grab::Corner(0), QUAD, QUAD[0], Pos2::new(200.0, 250.0)).unwrap();
        assert_eq!(sw[2], Pos2::new(300.0, 200.0), "the anchor stays");
        for q in [ne, sw] {
            let (w, h) = (q[1].x - q[0].x, q[0].y - q[3].y);
            assert!((w / h - 2.0).abs() < 1e-4, "the shape is kept: {q:?}");
        }
        // A pointer off the diagonal still scales along it (its shadow on the diagonal sets the size).
        let off = dragged_quad(Grab::Corner(2), QUAD, QUAD[2], Pos2::new(300.0, 100.0)).unwrap();
        assert!(off[2].x > 300.0 && off[2].y < 200.0, "{off:?}");
    }

    /// #5876: the pointer on, past or behind the anchor never makes a box with no size.
    #[test]
    fn a_scale_never_takes_the_box_to_nothing() {
        for now in [Pos2::new(100.0, 300.0), Pos2::new(0.0, 400.0), Pos2::new(-500.0, 900.0)] {
            let q = dragged_quad(Grab::Corner(2), QUAD, QUAD[2], now).unwrap();
            assert_eq!(q[0], Pos2::new(100.0, 300.0), "the anchor stays");
            assert!(q[1].x - q[0].x >= 10.0, "a box is left: {q:?}");
        }
        assert_eq!(dragged_quad(Grab::Body, QUAD, Pos2::ZERO, Pos2::new(f32::NAN, 0.0)), None);
        assert_eq!(dragged_quad(Grab::Corner(9), QUAD, Pos2::ZERO, Pos2::new(1.0, 1.0)), None);
        let flat = [Pos2::new(1.0, 1.0); 4];
        assert_eq!(dragged_quad(Grab::Corner(2), flat, Pos2::ZERO, Pos2::new(5.0, 5.0)), None);
    }

    /// #5876: the box in degrees is the south-west and north-east corners taken through the map, and is no box when it isn't one.
    #[test]
    fn the_box_comes_from_the_corners_and_is_refused_when_it_is_not_one() {
        // The screen as degrees: 1 point a hundredth of a degree, y up.
        let lonlat = |p: Pos2| Some(Coord::new(f64::from(p.x) / 100.0, -f64::from(p.y) / 100.0 + 5.0));
        assert_eq!(box_of(QUAD, lonlat), Some([1.0, 2.0, 3.0, 3.0]));
        // Across the antimeridian: the east reads below the west and is taken past it.
        let wrapped = |p: Pos2| Some(Coord::new(if p.x > 200.0 { -179.0 } else { 179.0 }, 5.0 - f64::from(p.y) / 100.0));
        assert_eq!(box_of(QUAD, wrapped), Some([179.0, 2.0, 181.0, 3.0]));
        // Past a pole, or a corner with no place.
        assert_eq!(box_of(QUAD, |p| Some(Coord::new(f64::from(p.x) / 100.0, 300.0 - f64::from(p.y)))), None, "north past the pole");
        assert_eq!(box_of(QUAD, |_| None), None);
        assert_eq!(box_of(QUAD, |_| Some(Coord::new(1.0, 1.0))), None, "no size");
    }

    /// #5876: a press a few points off a corner still takes the handle, and the scale follows the pointer's way from there:
    /// going away and coming back to the press scales nothing.
    #[test]
    fn a_press_off_the_corner_scales_by_the_pointers_way() {
        let press = Pos2::new(305.0, 200.0);
        let back = dragged_quad(Grab::Corner(2), QUAD, press, press).unwrap();
        assert!(close(back, QUAD), "no way, no scale: {back:?}");
        // The corner goes where it was plus the way the pointer went: 100 along the diagonal's shadow.
        let out = dragged_quad(Grab::Corner(2), QUAD, press, press + Vec2::new(200.0, -100.0)).unwrap();
        assert!(
            close(out, [Pos2::new(100.0, 300.0), Pos2::new(500.0, 300.0), Pos2::new(500.0, 100.0), Pos2::new(100.0, 100.0)]),
            "{out:?}"
        );
    }

    /// #5876: the map's own limit in latitude, not the poles', bounds a box: past it the outline would be drawn at the limit.
    #[test]
    fn a_box_past_the_mercator_limit_is_refused() {
        let at = |north: f64| move |p: Pos2| Some(Coord::new(f64::from(p.x) / 100.0, if p.y < 250.0 { north } else { 80.0 }));
        assert!(box_of(QUAD, at(85.0)).is_some());
        assert_eq!(box_of(QUAD, at(86.0)), None, "past the limit, short of the pole");
        let south = |p: Pos2| Some(Coord::new(f64::from(p.x) / 100.0, if p.y < 250.0 { -80.0 } else { -86.0 }));
        assert_eq!(box_of(QUAD, south), None);
    }

    /// #5876: a corner within reach is its handle, the rest of the box is the scan, and off it nothing is grabbed.
    #[test]
    fn a_press_takes_a_handle_then_the_scan_then_nothing() {
        let quad = [Pos2::new(0.0, 100.0), Pos2::new(200.0, 100.0), Pos2::new(200.0, 0.0), Pos2::new(0.0, 0.0)];
        assert_eq!(grab_at(quad, Pos2::new(3.0, 96.0)), Some(Grab::Corner(0)));
        assert_eq!(grab_at(quad, Pos2::new(205.0, 4.0)), Some(Grab::Corner(2)));
        assert_eq!(grab_at(quad, Pos2::new(100.0, 50.0)), Some(Grab::Body));
        assert_eq!(grab_at(quad, Pos2::new(100.0, 0.5)), Some(Grab::Body), "an edge is the scan");
        assert_eq!(grab_at(quad, Pos2::new(300.0, 50.0)), None);
        assert_eq!(grab_at(quad, Pos2::new(100.0, -26.0)), Some(Grab::Turn), "the turn handle stands there");
        assert_eq!(grab_at(quad, Pos2::new(100.0, -60.0)), None);
        // Four corners at one place: a press far from it is not on the scan, so the map pans.
        assert_eq!(grab_at([Pos2::new(5.0, 5.0); 4], Pos2::new(400.0, 400.0)), None);
    }

    /// #5932: a turn is clockwise on the screen (y down), about the box's centre, and turning back undoes it.
    #[test]
    fn a_turn_is_clockwise_about_the_centre() {
        let quarter = turned(QUAD, 90.0);
        // The centre is (200, 250): the south-west corner, 100 west and 50 south of it, goes 50 west and 100 north.
        assert!(
            close(quarter, [Pos2::new(150.0, 150.0), Pos2::new(150.0, 350.0), Pos2::new(250.0, 350.0), Pos2::new(250.0, 150.0)]),
            "{quarter:?}"
        );
        assert!(close(turned(QUAD, 0.0), QUAD));
        for t in [30.0, 135.0, 359.0, -20.0] {
            assert!(close(unturned(turned(QUAD, t), t), QUAD), "{t}");
        }
    }

    /// #5932: the turn handle stands beyond the middle of the top edge, on the side away from the centre, whatever the turn.
    #[test]
    fn the_turn_handle_stands_beyond_the_top_edge() {
        let h = turn_handle(QUAD).unwrap();
        assert!((h - Pos2::new(200.0, 200.0 - STEM)).length() < 1e-3, "{h:?}");
        // Turned half a turn, the top edge is below the box and so is the handle.
        let h = turn_handle(turned(QUAD, 180.0)).unwrap();
        assert!((h - Pos2::new(200.0, 300.0 + STEM)).length() < 1e-3, "{h:?}");
        assert_eq!(turn_handle([Pos2::new(1.0, 1.0); 4]), None, "a box with no size has no handle");
    }

    /// #5932: the handle is grabbed before the box it stands off from, and a corner or the scan are as before.
    #[test]
    fn a_press_on_the_handle_grabs_the_turn() {
        let h = turn_handle(QUAD).unwrap();
        assert_eq!(grab_at(QUAD, h + Vec2::new(3.0, 2.0)), Some(Grab::Turn));
        assert_eq!(grab_at(QUAD, Pos2::new(200.0, 250.0)), Some(Grab::Body));
        assert_eq!(grab_at(QUAD, Pos2::new(103.0, 297.0)), Some(Grab::Corner(0)));
        assert_eq!(grab_at(QUAD, h + Vec2::new(0.0, -40.0)), None);
    }

    /// #5932: a drag of the handle turns by the angle the pointer went round the centre since the press, the box turning with it;
    /// Shift takes the angle to a multiple of 15°.
    #[test]
    fn dragging_the_handle_turns_by_the_way_round_the_centre() {
        let centre = Pos2::new(200.0, 250.0);
        let (from, now) = (centre + Vec2::new(0.0, -100.0), centre + Vec2::new(100.0, 0.0));
        let (quad, turn) = dragged(Grab::Turn, QUAD, 0.0, from, now, false).unwrap();
        assert!((turn - 90.0).abs() < 1e-3, "straight up to straight right is a quarter turn clockwise: {turn}");
        assert!(close(quad, turned(QUAD, 90.0)));
        // From a box already turned by 10°, the same pointer way adds to it; the other way takes it off, kept in 0..360.
        let (quad, turn) = dragged(Grab::Turn, turned(QUAD, 10.0), 10.0, from, now, false).unwrap();
        assert!((turn - 100.0).abs() < 1e-3 && close(quad, turned(QUAD, 100.0)), "{turn}");
        let (_, turn) = dragged(Grab::Turn, QUAD, 0.0, now, from, false).unwrap();
        assert!((turn - 270.0).abs() < 1e-3, "{turn}");
        // Shift: 40° rounds to 45°, 37° to 30°, and the box is drawn at the angle it takes.
        for (way, want) in [(40.0f32, 45.0), (37.0, 30.0), (3.0, 0.0), (358.0, 0.0)] {
            let to = centre + Vec2::angled(way.to_radians() - std::f32::consts::FRAC_PI_2) * 100.0;
            let (quad, turn) = dragged(Grab::Turn, QUAD, 0.0, from, to, true).unwrap();
            assert!((turn - want).abs() < 1e-3, "{way}: {turn}");
            assert!(close(quad, turned(QUAD, want)), "{way}");
        }
        // A pointer on the centre has no angle.
        assert_eq!(dragged(Grab::Turn, QUAD, 0.0, from, centre, false), None);
        assert_eq!(dragged(Grab::Turn, QUAD, 0.0, from, Pos2::new(f32::NAN, 1.0), false), None);
    }

    /// #5932: a move or a scale of a turned box keeps its turn, and the box in degrees is the one it has turned back.
    #[test]
    fn moving_a_turned_box_keeps_its_turn() {
        let shown = turned(QUAD, 30.0);
        let (quad, turn) = dragged(Grab::Body, shown, 30.0, Pos2::new(200.0, 250.0), Pos2::new(220.0, 240.0), false).unwrap();
        assert_eq!(turn, 30.0);
        assert!(close(unturned(quad, turn), QUAD.map(|c| c + Vec2::new(20.0, -10.0))));
        // A corner pulled to twice the diagonal scales it from the opposite corner, which stays where it is drawn: the box turned
        // back is twice the size about the centre the turned one has.
        let (quad, _) = dragged(Grab::Corner(2), shown, 30.0, shown[2], shown[2] + (shown[2] - shown[0]), false).unwrap();
        assert!((quad[0] - shown[0]).length() < 1e-3, "the anchor stays");
        let centre = shown[0] + (Pos2::new(200.0, 250.0) - shown[0]) * 2.0;
        let rect = [(-200.0, 100.0), (200.0, 100.0), (200.0, -100.0), (-200.0, -100.0)].map(|(x, y)| centre + Vec2::new(x, y));
        assert!(close(unturned(quad, 30.0), rect), "{quad:?}");
    }
}
