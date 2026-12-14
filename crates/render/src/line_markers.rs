//! Markers and hash marks along a line (a stroke's [`LineMarkers`]), as QGIS's marker and hashed
//! lines draw them. They are placed along each part of the line as a whole, in device pixels, so
//! an interval counts from the line's start and its middle is the whole line's however much of it
//! shows; only the marks near the image are drawn.

use crate::Canvas;
use rustgis_map::{LineMark, LineMarkers, LineStroke, Marker, Picture, Placements, Rgba};
use tiny_skia::{FillRule, LineCap, Path, PathBuilder, Stroke, Transform};

use crate::{marker_path, marker_reach, paint};

/// The most marks one stroke draws on one feature, so an interval far shorter than the line
/// seen whole can't take the time. Marks left out past it are said ([`draw`]).
pub(crate) const MAX_MARKS: usize = 20_000;

/// A part of a line in device pixels, and how far along it each vertex is. Vertices on top of the
/// one before are left out, so every segment has a direction.
pub(crate) struct Run {
    pts: Vec<(f64, f64)>,
    at: Vec<f64>,
}

impl Run {
    /// The run through `pts`, or `None` when it has no length.
    pub(crate) fn new(pts: impl IntoIterator<Item = (f64, f64)>) -> Option<Run> {
        let (mut out, mut at) = (Vec::<(f64, f64)>::new(), Vec::new());
        for p in pts {
            if !(p.0.is_finite() && p.1.is_finite()) {
                continue;
            }
            match out.last() {
                Some(q) => {
                    let d = (p.0 - q.0).hypot(p.1 - q.1);
                    if d > 1e-9 {
                        at.push(at.last().copied().unwrap_or(0.0) + d);
                        out.push(p);
                    }
                }
                None => {
                    at.push(0.0);
                    out.push(p);
                }
            }
        }
        (out.len() >= 2).then_some(Run { pts: out, at })
    }

    fn len(&self) -> f64 {
        self.at.last().copied().unwrap_or(0.0)
    }

    /// Its vertices, in device pixels.
    pub(crate) fn points(&self) -> &[(f64, f64)] {
        &self.pts
    }

    /// The segment `d` along the line falls on (the first or the last past its ends).
    fn segment(&self, d: f64) -> usize {
        let i = self.at.partition_point(|a| *a <= d);
        i.saturating_sub(1).min(self.pts.len().saturating_sub(2))
    }

    /// The unit direction of segment `i`.
    fn dir(&self, i: usize) -> (f64, f64) {
        match (self.pts.get(i), self.pts.get(i + 1)) {
            (Some(a), Some(b)) => {
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let l = dx.hypot(dy);
                if l > 0.0 { (dx / l, dy / l) } else { (1.0, 0.0) }
            }
            _ => (1.0, 0.0),
        }
    }

    /// The point `d` along the line (kept on it) and the direction there.
    fn at_dist(&self, d: f64) -> ((f64, f64), (f64, f64)) {
        let d = d.clamp(0.0, self.len());
        let i = self.segment(d);
        let (Some(a), Some(a0)) = (self.pts.get(i), self.at.get(i)) else { return ((0.0, 0.0), (1.0, 0.0)) };
        let dir = self.dir(i);
        let t = d - a0;
        ((a.0 + dir.0 * t, a.1 + dir.1 * t), dir)
    }

    /// The direction from `stretch / 2` before `d` to as far after it, or the segment's where that
    /// has no length.
    fn averaged(&self, d: f64, stretch: f64) -> (f64, f64) {
        let ((a, _), (b, _)) = (self.at_dist(d - stretch / 2.0), self.at_dist(d + stretch / 2.0));
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let l = dx.hypot(dy);
        if l > 1e-9 { (dx / l, dy / l) } else { self.at_dist(d).1 }
    }

    /// The direction at vertex `i`: halfway between its segments' at an inner vertex.
    fn vertex_dir(&self, i: usize) -> (f64, f64) {
        let after = self.dir(i.min(self.pts.len().saturating_sub(2)));
        if i == 0 || i + 1 >= self.pts.len() {
            return after;
        }
        let before = self.dir(i - 1);
        let (x, y) = (before.0 + after.0, before.1 + after.1);
        let l = x.hypot(y);
        if l > 1e-9 { (x / l, y / l) } else { before }
    }
}

/// Where marks show: the image, widened by how far a mark reaches, in device pixels.
#[derive(Clone, Copy)]
struct Window {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
}

impl Window {
    fn contains(&self, p: (f64, f64)) -> bool {
        p.0 >= self.x0 && p.0 <= self.x1 && p.1 >= self.y0 && p.1 <= self.y1
    }

    /// The stretch of the segment from `a` to `b` inside it, as fractions of the way from `a`
    /// (Liang–Barsky); `None` when it passes outside.
    fn meets(&self, a: (f64, f64), b: (f64, f64)) -> Option<(f64, f64)> {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let (mut t0, mut t1) = (0.0f64, 1.0f64);
        for (p, q) in [(-dx, a.0 - self.x0), (dx, self.x1 - a.0), (-dy, a.1 - self.y0), (dy, self.y1 - a.1)] {
            if p == 0.0 {
                if q < 0.0 {
                    return None;
                }
            } else {
                let r = q / p;
                if p < 0.0 {
                    t0 = t0.max(r);
                } else {
                    t1 = t1.min(r);
                }
                if t0 > t1 {
                    return None;
                }
            }
        }
        Some((t0, t1))
    }
}

/// The places along `run` a stroke's marks go, in turn: each point and the line's direction
/// there. At most `room`, and only those in `near`; at every interval, without visiting the
/// segments outside it.
fn places(run: &Run, m: &LineMarkers, ppp: f64, near: Window, room: usize) -> Vec<((f64, f64), (f64, f64))> {
    places_but(run, m, ppp, near, None, room).0
}

/// [`places`], but for those in `but`; and whether a mark that shows was left out, the room
/// taken (#4079). The places stop at the first such mark: past the room, only one more mark of
/// each segment at an interval is looked at (those in `but` skipped at once), and the others in
/// turn until one shows.
fn places_but(
    run: &Run,
    m: &LineMarkers,
    ppp: f64,
    near: Window,
    but: Option<Window>,
    room: usize,
) -> (Vec<((f64, f64), (f64, f64))>, bool) {
    let mut out = Vec::new();
    let len = run.len();
    let along = f64::from(m.offset_along) * ppp;
    let shows = |p: (f64, f64)| near.contains(p) && !but.is_some_and(|b| b.contains(p));
    let mut capped = false;
    let push = |out: &mut Vec<_>, left_out: &mut bool, p: ((f64, f64), (f64, f64))| {
        if shows(p.0) {
            if out.len() < room {
                out.push(p);
            } else {
                *left_out = true;
            }
        }
    };
    let last = run.pts.len().saturating_sub(1);
    if m.at.has(Placements::INTERVAL) {
        let step = f64::from(m.interval).max(f64::from(rustgis_map::symbology::MIN_MARKER_INTERVAL)) * ppp;
        let stretch = f64::from(m.average_angle) * ppp;
        // Segment by segment, skipping those off the image without visiting their marks.
        for i in 0..last {
            let (Some(a), Some(b), Some(d0), Some(d1)) = (run.pts.get(i), run.pts.get(i + 1), run.at.get(i), run.at.get(i + 1)) else {
                continue;
            };
            // Only the stretch of it near the image.
            let Some((t0, t1)) = near.meets(*a, *b) else { continue };
            let (from, to) = (d0 + (d1 - d0) * t0, d0 + (d1 - d0) * t1);
            let mut k = ((from - along) / step).ceil().max(0.0);
            // Each mark on one segment: past its end it's the next one's (the last keeps its end).
            let past = |d: f64| d > to || (d == *d1 && i + 1 < last);
            while out.len() < room {
                let d = along + k * step;
                if past(d) {
                    break;
                }
                let (p, dir) = run.at_dist(d);
                let dir = if stretch > 0.0 { run.averaged(d, stretch) } else { dir };
                push(&mut out, &mut capped, (p, dir));
                k += 1.0;
            }
            // The room taken: the next mark of the segment that shows is left out. One in `but`
            // jumps to the first past the segment's stretch in it.
            if out.len() >= room {
                let d = along + k * step;
                if let Some((_, t)) = but.filter(|w| !past(d) && w.contains(run.at_dist(d).0)).and_then(|w| w.meets(*a, *b)) {
                    k = k.max(((d0 + (d1 - d0) * t - along) / step).floor() + 1.0);
                }
                let d = along + k * step;
                if !past(d) && shows(run.at_dist(d).0) {
                    return (out, true);
                }
            }
        }
    }
    let vertices = m.at.has(Placements::VERTICES);
    if vertices || m.at.has(Placements::INNER_VERTICES) {
        for i in 0..=last {
            if !vertices && (i == 0 || i == last) {
                continue;
            }
            let (Some(p), Some(d)) = (run.pts.get(i), run.at.get(i)) else { continue };
            if along == 0.0 {
                push(&mut out, &mut capped, (*p, run.vertex_dir(i)))
            } else {
                push(&mut out, &mut capped, run.at_dist(d + along))
            }
            if capped {
                return (out, true);
            }
        }
    }
    // A first or last vertex already marked as a vertex isn't marked again.
    if m.at.has(Placements::FIRST) && !vertices {
        push(&mut out, &mut capped, run.at_dist(along));
    }
    if m.at.has(Placements::LAST) && !vertices {
        let (p, dir) = run.at_dist(len - along);
        push(&mut out, &mut capped, (p, if along == 0.0 { run.dir(last.saturating_sub(1)) } else { dir }));
    }
    if m.at.has(Placements::MIDDLE) {
        push(&mut out, &mut capped, run.at_dist(len / 2.0 + along));
    }
    if m.at.has(Placements::SEGMENT_MIDDLES) {
        for i in 0..last {
            let (Some(d0), Some(d1)) = (run.at.get(i), run.at.get(i + 1)) else { continue };
            push(&mut out, &mut capped, run.at_dist((d0 + d1) / 2.0 + along));
            if capped {
                return (out, true);
            }
        }
    }
    (out, capped)
}

/// The part of a `w` by `h` picture's surroundings, in device pixels, where a mark of `m` may
/// show: those whose place is outside it aren't drawn, and take none of [`MAX_MARKS`].
fn draw_window(m: &LineMarkers, width: f32, offset: f32, ppp: f32, (w, h): (f64, f64)) -> Window {
    // A character can reach past its size (a shape stays within it).
    let extent = match m.mark {
        LineMark::Marker(shape) => 2.0 * marker_reach(shape).max(0.5),
        LineMark::Hash => 1.0,
    };
    let reach = f64::from(m.size.max(0.0) * ppp * extent + width * ppp) + f64::from(offset * ppp).abs() + 2.0;
    Window { x0: -reach, y0: -reach, x1: w + reach, y1: h + reach }
}

/// Where along `runs` (device pixels) the marks `m` of a stroke `width` points wide and shifted
/// `offset` points are drawn on a picture of `size` device pixels, in turn: those [`draw`] draws
/// on a picture without a drop shadow's pad round it.
pub(crate) fn mark_places(runs: &[Run], m: &LineMarkers, width: f32, offset: f32, ppp: f32, size: (f64, f64)) -> Vec<(f64, f64)> {
    let near = draw_window(m, width, offset, ppp, size);
    let offset = f64::from(offset * ppp);
    let mut out = Vec::new();
    for run in runs {
        for ((x, y), (dx, dy)) in places(run, m, f64::from(ppp), near, MAX_MARKS.saturating_sub(out.len())) {
            out.push((x - dy * offset, y + dx * offset));
        }
    }
    out
}

/// Which of a line's two drawings its strokes are: a selected line's halo, under it, or the line.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Pass {
    Halo,
    Ink,
}

/// Draws a stroke's marks (`m`) along each of `runs`: in `color`, `width` their outline's or a hash
/// mark's line's, `offset` points to the right of the line. `ppp` is pixels per point.
///
/// An image marker is drawn as a point's is, whatever the colour, its outline left out; one that
/// doesn't decode is drawn as a circle. In the [`Pass::Halo`] (a selected line's halo, drawn under
/// its strokes), an image draws only a frame in its outline's colour, the image itself coming with
/// the strokes.
///
/// Gives whether marks that show were left out past [`MAX_MARKS`] (#4079): on the map, or past its
/// edge where they cast its drop shadow or outer glow.
#[expect(clippy::too_many_arguments, reason = "the marks, the stroke they come with and the pass they are drawn in")]
pub(crate) fn draw(pm: &mut Canvas, runs: &[Run], m: &LineMarkers, color: Rgba, width: f32, offset: f32, ppp: f32, pass: Pass) -> bool {
    if !shows(m, color, width) {
        return false;
    }
    let picture = drawn_picture(m);
    let outline = m.outline.filter(|c| c.a() > 0 && width > 0.0);
    let hash = matches!(m.mark, LineMark::Hash);
    let size = m.size.max(0.0) * ppp;
    // The mark at the origin, the line running along x: a marker, or a hash mark across it.
    let shape: Option<Path> = match m.mark {
        LineMark::Marker(shape) => marker_path(0.0, 0.0, size.max(ppp) / 2.0, shape),
        LineMark::Hash => {
            let mut pb = PathBuilder::new();
            pb.move_to(0.0, -size / 2.0);
            pb.line_to(0.0, size / 2.0);
            pb.finish()
        }
    };
    let Some(shape) = shape else { return false };
    let stroke = Stroke { width: (width * ppp).max(crate::MIN_STROKE_PX), line_cap: LineCap::Butt, ..Stroke::default() };
    let offset = f64::from(offset * ppp);
    let near = draw_window(m, width, (offset / f64::from(ppp)) as f32, ppp, (f64::from(pm.width()), f64::from(pm.height())));
    // As far past the map as a drop shadow reaches onto it.
    let past = pm.drawn_past();
    let padded = Window {
        x0: near.x0 - f64::from(past.left),
        y0: near.y0 - f64::from(past.top),
        x1: near.x1 + f64::from(past.right),
        y1: near.y1 + f64::from(past.bottom),
    };
    // The map's marks first, with all the room, as without a shadow; those past its edge, for
    // their shadow, with what's left.
    let windows = [(near, None), (padded, Some(near))];
    let mut room = MAX_MARKS;
    // Whether marks that show were left out. With no room left, the places still look for one,
    // stopping at the first.
    let mut capped = false;
    for (window, but) in windows.into_iter().take(if past.is_none() { 1 } else { 2 }) {
        for run in runs {
            if capped {
                break;
            }
            let (places, left_out) = places_but(run, m, f64::from(ppp), window, but, room);
            capped |= left_out;
            for ((x, y), (dx, dy)) in places {
                room = room.saturating_sub(1);
                // Shifted to the right of the line's direction (on screen, y down).
                let (x, y) = (x - dy * offset, y + dx * offset);
                let turn = if m.rotate { dy.atan2(dx).to_degrees() as f32 } else { 0.0 } + m.angle;
                let t = Transform::from_rotate(turn).post_translate(x as f32, y as f32);
                if let Some(p) = picture
                    && crate::picture_marker(
                        pm,
                        p,
                        size.max(ppp),
                        t,
                        1.0,
                        if pass == Pass::Halo { m.outline } else { None },
                        pass == Pass::Ink,
                        ppp,
                    )
                {
                    continue;
                }
                if hash {
                    pm.stroke_path(&shape, &paint(color, 1.0), &stroke, t, None);
                    continue;
                }
                if color.a() > 0 {
                    pm.fill_path(&shape, &paint(color, 1.0), FillRule::Winding, t, None);
                }
                if let Some(o) = outline {
                    pm.stroke_path(&shape, &paint(o, 1.0), &stroke, t, None);
                }
            }
        }
    }
    capped
}

/// How far from a line (points) its stacked `strokes` reach, for culling. A stroke: four times its
/// offset (the shifted line's mitred corners, `offset_polyline`, reach that far) and twice
/// its width (`width`, the feature's, where it takes that), as far as tiny-skia's default mitre
/// limit, 4, lets a corner reach. Its marks: its offset and a marker as far as its corners however
/// it's turned (at least a point across, as [`draw`] draws it), and twice its outline's width (its
/// mitred points, at the same limit).
pub(crate) fn reach(strokes: &[LineStroke], width: f32) -> f32 {
    strokes
        .iter()
        .map(|s| {
            let w = s.width.unwrap_or(width).max(0.0);
            let off = s.offset.abs();
            let arrow = s.arrow.map_or(0.0, |a| crate::line_arrows::reach(&a, w, s.offset));
            let own = match s.markers {
                Some(m) => match m.mark {
                    LineMark::Marker(shape) => {
                        off + m.size.max(1.0) * marker_reach(shape).max(crate::point_marks::turned_reach(shape)) + 2.0 * w
                    }
                    LineMark::Hash => off + m.size.max(0.0) / 2.0 + w,
                },
                // An arrow alone draws no line.
                None if s.arrow.is_some() => 0.0,
                None => 4.0 * off + 2.0 * w,
            };
            own.max(arrow)
        })
        .fold(0.0, f32::max)
}

/// Whether marks `m` of a stroke of `color`, `width` points wide, show anything as [`draw`] draws
/// them: an image that decodes, a hash mark of some width and colour, or a marker with a shape
/// (not a blank character, [`crate::blank_marker`]) and a fill or an outline that shows.
pub(crate) fn shows(m: &LineMarkers, color: Rgba, width: f32) -> bool {
    let outline = m.outline.is_some_and(|c| c.a() > 0 && width > 0.0);
    drawn_picture(m).is_some()
        || match m.mark {
            LineMark::Hash => width > 0.0 && color.a() > 0,
            LineMark::Marker(shape) => !crate::blank_marker(shape) && (color.a() > 0 || outline),
        }
}

/// The image marks `m` draw, if they are images that decode (one that doesn't is drawn as a circle).
pub(crate) fn drawn_picture(m: &LineMarkers) -> Option<Picture> {
    match m.mark {
        LineMark::Marker(Marker::Picture(p)) if crate::picture_marker_draws(p) => Some(p),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Window = Window { x0: -1e12, y0: -1e12, x1: 1e12, y1: 1e12 };

    fn run(pts: &[(f64, f64)]) -> Run {
        Run::new(pts.iter().copied()).unwrap()
    }

    fn at(r: &Run, m: LineMarkers) -> Vec<(f64, f64)> {
        places(r, &m, 1.0, ALL, MAX_MARKS).into_iter().map(|(p, _)| p).collect()
    }

    /// A shifted stroke reaches as far as its mitred corners (four times its offset) and twice its
    /// width; a marker at least as far as a point-wide one, the smallest drawn, and its outline's
    /// mitred points.
    #[test]
    fn a_lines_reach_covers_mitred_offsets_and_tiny_markers() {
        let shifted = LineStroke { offset: -8.0, width: Some(0.1), ..LineStroke::default() };
        assert!((reach(&[shifted], 1.0) - (32.0 + 0.2)).abs() < 1e-4);
        let tiny = LineMarkers { mark: LineMark::Marker(Marker::Circle), size: 0.2, ..LineMarkers::default() };
        let marked = LineStroke { width: Some(0.0), markers: Some(tiny), ..LineStroke::default() };
        assert!((reach(&[marked], 1.0) - 0.6).abs() < 1e-4, "a point across, to its 0.6");
        // A thick outline's mitred points reach twice its width past the shape.
        let star = LineMarkers { mark: LineMark::Marker(Marker::Star), size: 10.0, ..LineMarkers::default() };
        let outlined = LineStroke { width: Some(20.0), markers: Some(star), ..LineStroke::default() };
        assert!((reach(&[outlined], 1.0) - (6.0 + 40.0)).abs() < 1e-4);
        assert_eq!(reach(&[], 1.0), 0.0);
    }

    #[test]
    fn marks_go_at_every_interval_from_the_start_and_at_each_place_asked() {
        let r = run(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)]);
        let every = LineMarkers { interval: 5.0, ..LineMarkers::default() };
        assert_eq!(at(&r, every), vec![(0.0, 0.0), (5.0, 0.0), (10.0, 0.0), (10.0, 5.0), (10.0, 10.0)]);
        let shifted = LineMarkers { interval: 5.0, offset_along: 2.0, ..LineMarkers::default() };
        assert_eq!(at(&r, shifted), vec![(2.0, 0.0), (7.0, 0.0), (10.0, 2.0), (10.0, 7.0)]);
        let ends = LineMarkers { at: Placements::FIRST.with(Placements::LAST), ..LineMarkers::default() };
        assert_eq!(at(&r, ends), vec![(0.0, 0.0), (10.0, 10.0)]);
        let middle = LineMarkers { at: Placements::MIDDLE, ..LineMarkers::default() };
        assert_eq!(at(&r, middle), vec![(10.0, 0.0)]);
        let inner = LineMarkers { at: Placements::INNER_VERTICES.with(Placements::SEGMENT_MIDDLES), ..LineMarkers::default() };
        assert_eq!(at(&r, inner), vec![(10.0, 0.0), (5.0, 0.0), (10.0, 5.0)]);
        // A vertex mark doesn't double the first and last.
        let vertices = LineMarkers { at: Placements::VERTICES.with(Placements::FIRST), ..LineMarkers::default() };
        assert_eq!(at(&r, vertices).len(), 3);
    }

    #[test]
    fn marks_turn_with_the_line_and_halfway_at_a_bend() {
        let r = run(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)]);
        let m = LineMarkers { at: Placements::VERTICES, ..LineMarkers::default() };
        let dirs: Vec<(f64, f64)> = places(&r, &m, 1.0, ALL, 10).into_iter().map(|(_, d)| d).collect();
        let h = std::f64::consts::FRAC_1_SQRT_2;
        assert_eq!(dirs.len(), 3);
        assert!((dirs[0].0 - 1.0).abs() < 1e-12 && dirs[0].1.abs() < 1e-12);
        assert!((dirs[1].0 - h).abs() < 1e-12 && (dirs[1].1 - h).abs() < 1e-12);
        assert!(dirs[2].0.abs() < 1e-12 && (dirs[2].1 - 1.0).abs() < 1e-12);
        // Averaged over a stretch, a mark right at the bend turns halfway too.
        let avg = LineMarkers { interval: 10.0, average_angle: 4.0, ..LineMarkers::default() };
        let d = places(&r, &avg, 1.0, ALL, 10);
        assert!((d[1].1.0 - h).abs() < 1e-12 && (d[1].1.1 - h).abs() < 1e-12);
    }

    #[test]
    fn marks_off_the_image_are_skipped_without_visiting_them() {
        // A line a hundred million pixels long, a mark every pixel: only those near x 0..100 count.
        let r = run(&[(-5e7, 0.0), (5e7, 0.0)]);
        let m = LineMarkers { interval: 1.0, ..LineMarkers::default() };
        let near = Window { x0: 0.0, y0: -10.0, x1: 100.0, y1: 10.0 };
        assert!(near.meets((-5e7, 0.0), (5e7, 0.0)).is_some() && near.meets((-5e7, 20.0), (5e7, 20.0)).is_none());
        let got = places(&r, &m, 1.0, near, MAX_MARKS);
        assert_eq!(got.len(), 101);
        // And however many show, no more than the room.
        let all = places(&r, &m, 1.0, ALL, MAX_MARKS);
        assert_eq!(all.len(), MAX_MARKS);
    }

    /// The places say a mark was left out only when one that shows was: not when the room holds
    /// them all, nor for those in `but`, which are skipped to look past them (#4079).
    #[test]
    fn marks_left_out_are_said_only_when_one_shows() {
        // 101 marks, at 0 to 100.
        let r = run(&[(0.0, 0.0), (100.0, 0.0)]);
        let m = LineMarkers { interval: 1.0, ..LineMarkers::default() };
        let said = |m: &LineMarkers, but: Option<Window>, room: usize| {
            let (got, capped) = places_but(&r, m, 1.0, ALL, but, room);
            (got.len(), capped)
        };
        assert_eq!(said(&m, None, 101), (101, false));
        assert_eq!(said(&m, None, 100), (100, true));
        // Those from 50 to 80 in `but`: 70 show. Room for 50 leaves those from 81 out.
        let but = Window { x0: 50.0, y0: -1.0, x1: 80.0, y1: 1.0 };
        assert_eq!(said(&m, Some(but), 70), (70, false));
        assert_eq!(said(&m, Some(but), 50), (50, true));
        // With no room, `but` from 0 to 80 leaves the one at 81 out; `but` over the whole line, none.
        assert_eq!(said(&m, Some(Window { x0: -1.0, ..but }), 0), (0, true));
        assert_eq!(said(&m, Some(Window { x0: -1.0, x1: 101.0, ..but }), 0), (0, false));
        // A mark at a vertex left out is said too.
        let vertices = LineMarkers { at: Placements::VERTICES, ..LineMarkers::default() };
        assert_eq!(said(&vertices, None, 1), (1, true));
        assert_eq!(said(&vertices, None, 2), (2, false));
    }

    /// The room taken by one part of a line, a mark of the next part left out is said; the room
    /// taken exactly, nothing is (#4079).
    #[test]
    fn a_part_past_the_room_is_said() {
        // 20,000 vertices on a 100 by 50 pixel grid, half a pixel apart, then a part of two.
        let full = Run::new((0..20_000).map(|i| (f64::from(i % 200) * 0.5, f64::from(i / 200) * 0.5))).unwrap();
        let more = run(&[(10.0, 10.0), (20.0, 20.0)]);
        let m = LineMarkers { at: Placements::VERTICES, ..LineMarkers::default() };
        let drawn = |runs: &[Run]| {
            let mut pm = Canvas::new(100, 100).unwrap();
            draw(&mut pm, runs, &m, Rgba::rgb(200, 0, 0), 0.0, 0.0, 1.0, Pass::Ink)
        };
        assert!(!drawn(std::slice::from_ref(&full)));
        assert!(drawn(&[full, more]));
    }

    /// A line with more marks in view than a stroke draws is said once for its layer, its lines
    /// counted; one whose marks all draw says nothing (#4079).
    #[test]
    fn marks_past_what_a_stroke_draws_are_said() {
        use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
        use rustgis_map::{Basemap, Camera, Map, Rgba};
        // Lines sweeping `n` times across a 120 by 100 point map, 100 points a sweep, between 40
        // points below its centre and 40 above: 200 marks a sweep, at a mark every half point.
        // A feature with no shape first, for a line's row not to be its place among those drawn.
        // `two`: two strokes of marks, at their own `levels`. `seen`: the layer's opacity, whole or
        // none. `selected`: the rows selected, the first line's being 1.
        let said = |lines: &[u32], two: bool, levels: bool, seen: bool, selected: &[usize]| {
            let mut d = Dataset::new("line", GeometryType::Polyline, Vec::new());
            d.push(None, Vec::new());
            for &n in lines {
                let at = |i: u32| (if i.is_multiple_of(2) { -50.0 } else { 50.0 }, f64::from(i) * 80.0 / f64::from(n) - 40.0);
                let pts = (0..=n).map(at).map(|(x, y)| rustgis_geom::merc_to_lonlat(Coord::new(x * 20.0, y * 20.0))).collect();
                d.push(Some(Geometry::Line(vec![pts])), Vec::new());
            }
            let mut map = Map::new("Map");
            map.basemap = Basemap::Blank;
            map.graticule = false;
            let id = map.add_dataset(d);
            let marks = LineMarkers { size: 1.0, interval: 0.5, ..LineMarkers::default() };
            let stroke = LineStroke { color: Some(Rgba::rgb(200, 0, 0)), width: Some(0.0), markers: Some(marks), ..LineStroke::default() };
            let layer = map.layer_mut(id).unwrap();
            layer.line_strokes = vec![stroke];
            if two {
                layer.line_strokes = vec![LineStroke { level: Some(0), ..stroke }, LineStroke { level: Some(1), ..stroke }];
                layer.stroke_levels = levels;
            }
            layer.selection = selected.to_vec();
            layer.transparency = if seen { 0.0 } else { 100.0 };
            let camera = Camera { center: Coord::new(0.0, 0.0), res: 20.0, bearing: 0.0, pitch: 0.0 };
            let view = crate::View { width: 120.0, height: 100.0, pixels_per_point: 1.0, camera, sky: false };
            let (_, said) = crate::shadows_said(|| crate::render_pixmap(&mut map, &view).unwrap());
            said.notices.into_iter().map(|n| n.text).collect::<Vec<_>>()
        };
        // 1,000 marks: all drawn.
        let none = Vec::<String>::new();
        assert_eq!(said(&[5], false, false, true, &[]), none);
        // Two lines of 25,000 marks and one of 1,000: two lines said, in one notice.
        let capped = "line: 2 line(s) have more marks or arrows than are drawn, as a stroke draws at most 20,000 of them on a line (fewer arrows along huge curves), those past the map's edge for a drop shadow or outer glow included; zooming in, or a longer interval between marks placed at an interval, may draw them all";
        assert_eq!(said(&[125, 5, 125], false, false, true, &[]), vec![capped.to_string()]);
        // Still one each with two strokes of marks, drawn together or a level at a time with the
        // first line's highlight over it: not one a stroke, a level or a drawing.
        assert_eq!(said(&[125, 5, 125], true, false, true, &[1]), vec![capped.to_string()]);
        assert_eq!(said(&[125, 5, 125], true, true, true, &[1]), vec![capped.to_string()]);
        // A layer wholly transparent shows only a selected line's marks, its highlight drawing them
        // over it: only that line is said, whether its strokes are drawn together or by level, and
        // none with only the line of 1,000 selected, or none.
        let one = capped.replace("line: 2 line(s)", "line: 1 line(s)");
        for (two, levels) in [(false, false), (true, false), (true, true)] {
            assert_eq!(said(&[125, 5, 125], two, levels, false, &[]), none, "{two} {levels}");
            assert_eq!(said(&[125, 5, 125], two, levels, false, &[2]), none, "{two} {levels}");
            assert_eq!(said(&[125, 5, 125], two, levels, false, &[1]), vec![one.clone()], "{two} {levels}");
        }
    }

    #[test]
    fn a_run_without_length_has_no_marks() {
        assert!(Run::new([(1.0, 1.0), (1.0, 1.0)]).is_none());
        assert!(Run::new([(f64::NAN, 0.0), (1.0, 1.0)]).is_none());
    }
}
