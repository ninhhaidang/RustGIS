//! Arrows along a line (a stroke's [`LineArrow`]), drawn as QGIS's arrow line draws them: each
//! arrow is a centre line (a segment, or an arc of the circle through three of the line's
//! vertices) with a width profile along it (the body narrowing or widening from its tail to its
//! head, then the head(s)), worked out along each part of the line in device pixels. Only the
//! arrows near the image are drawn.

use rustgis_geom::{Coord, Extent};
use rustgis_map::{ArrowHalf, ArrowHeads, LineArrow, Rgba};
use tiny_skia::{FillRule, LineCap, LineJoin, PathBuilder, Stroke, Transform};

use crate::line_markers::Run;
use crate::{Canvas, paint};

/// The most arrows one stroke draws on one feature, so a line of many short segments seen whole
/// can't take the time. Arrows left out past it are said, as marks are.
pub(crate) const MAX_ARROWS: usize = crate::line_markers::MAX_MARKS;

/// The most points one stroke's arrows on one feature are built with, so arrows along many huge
/// arcs can't take the time either: each is drawn as it is built, and those past it are left out
/// and said, as past [`MAX_ARROWS`].
const MAX_ARROW_POINTS: usize = 1 << 20;

/// The most points one edge of a curved arrow is drawn with between two of its corners, so a
/// huge arc seen close up can't take the time: past about 850,000 pixels across, an arc of half a
/// turn then strays more than [`ARC_TOLERANCE`].
const MAX_ARC_POINTS: usize = 2048;

/// Three points are in line where the sine of the angle between their two chords is under this:
/// their circle would be over half a million times their distance across, past what drawing
/// along it can follow.
const IN_LINE: f64 = 1e-6;

/// How far (pixels) an arc's straight steps may stray from it.
const ARC_TOLERANCE: f64 = 0.25;

type P = (f64, f64);

fn add(a: P, b: P) -> P {
    (a.0 + b.0, a.1 + b.1)
}

fn sub(a: P, b: P) -> P {
    (a.0 - b.0, a.1 - b.1)
}

fn mul(a: P, k: f64) -> P {
    (a.0 * k, a.1 * k)
}

fn dist(a: P, b: P) -> f64 {
    (b.0 - a.0).hypot(b.1 - a.1)
}

/// An arrow's sizes in device pixels; widths and thickness as half widths, from the centre line.
#[derive(Clone, Copy)]
struct Sizes {
    start_width: f64,
    width: f64,
    head_length: f64,
    head_thickness: f64,
    heads: ArrowHeads,
    half: ArrowHalf,
    offset: f64,
}

impl Sizes {
    /// `a`'s, shifted `offset` points, at `ppp` pixels a point.
    fn of(a: &LineArrow, offset: f32, ppp: f32) -> Sizes {
        let k = f64::from(ppp);
        Sizes {
            start_width: f64::from(a.start_width) * k,
            width: f64::from(a.end_width) * k,
            head_length: f64::from(a.head_length) * k,
            head_thickness: f64::from(a.head_thickness) * k,
            heads: a.heads,
            half: a.half,
            offset: f64::from(offset) * k,
        }
    }

    /// The length the heads take: a line shorter is lengthened to hold them.
    fn heads_length(&self) -> f64 {
        match self.heads {
            ArrowHeads::Both => 2.0 * self.head_length,
            _ => self.head_length,
        }
    }

    /// The right side's outline along a centre line `len` long, as (distance along, distance to
    /// the right) from the tail's end to the tip's: the body's edge, then each head's corners.
    fn profile(&self, len: f64) -> Vec<(f64, f64)> {
        let (sw, w, ht) = (self.start_width / 2.0, self.width / 2.0, self.head_thickness);
        match self.heads {
            ArrowHeads::End => {
                let base = (len - self.head_length).max(0.0);
                vec![(0.0, sw), (base, w), (base, ht), (len, 0.0)]
            }
            ArrowHeads::Start => {
                let base = self.head_length.min(len);
                vec![(0.0, 0.0), (base, ht), (base, w), (len, sw)]
            }
            ArrowHeads::Both => {
                let hl = self.head_length.min(len / 2.0);
                vec![(0.0, 0.0), (hl, ht), (hl, w), (len - hl, w), (len - hl, ht), (len, 0.0)]
            }
        }
    }
}

/// An arrow's centre line: a segment, or an arc.
enum Spine {
    /// From `from`, `len` along the unit direction `dir`.
    Segment { from: P, dir: P, len: f64 },
    /// Round `centre`, `radius` out, from the angle `start` (radians, y down), turning `turn`
    /// (+1 the way the angle grows, -1 the other) for `len`.
    Arc { centre: P, radius: f64, start: f64, turn: f64, len: f64 },
}

impl Spine {
    fn len(&self) -> f64 {
        match self {
            Spine::Segment { len, .. } | Spine::Arc { len, .. } => *len,
        }
    }

    /// The point `along` its length and `right` of it (of the way it runs, on the screen).
    fn at(&self, along: f64, right: f64) -> P {
        match *self {
            Spine::Segment { from, dir, .. } => add(add(from, mul(dir, along)), mul((-dir.1, dir.0), right)),
            Spine::Arc { centre, radius, start, turn, .. } => {
                let a = start + turn * along / radius;
                // Running the way the angle grows (y down), the right is towards the centre.
                let r = radius - turn * right;
                (centre.0 + r * a.cos(), centre.1 + r * a.sin())
            }
        }
    }

    /// How many steps an edge `right` of it takes from `s0` to `s1` along it: one on a segment;
    /// on an arc, enough that none strays [`ARC_TOLERANCE`] from it, at most [`MAX_ARC_POINTS`].
    fn steps(&self, s0: f64, s1: f64, right: f64) -> usize {
        match *self {
            Spine::Segment { .. } => 1,
            Spine::Arc { radius, .. } => {
                let r = radius + right.abs();
                // The angle one step may turn: its chord then strays the tolerance at its middle. On
                // a huge circle the tolerance is too small a share of it for `1 - x` to tell, so
                // the angle's small-angle form is taken there.
                let x = (ARC_TOLERANCE / r).min(1.0);
                let step = if x < 1e-8 { 2.0 * (2.0 * x).sqrt() } else { 2.0 * (1.0 - x).acos() };
                let n = ((s1 - s0).abs() / radius / step).ceil();
                // Past any number (no step at all), the most; of no length, one.
                if n.is_nan() { 1 } else { (n.min(MAX_ARC_POINTS as f64) as usize).clamp(1, MAX_ARC_POINTS) }
            }
        }
    }

    /// Adds the edge through `stations` (distance along, distance right) to `out`, from the
    /// first to the last: straight between two on a segment, along the arc between two on an arc,
    /// the distance right going evenly from one to the next.
    fn edge(&self, stations: &[(f64, f64)], out: &mut Vec<P>) {
        let mut push = |p: P| {
            if out.last().is_none_or(|q| dist(*q, p) > 1e-9) {
                out.push(p);
            }
        };
        let Some(&(s, x)) = stations.first() else { return };
        push(self.at(s, x));
        for w in stations.windows(2) {
            let ((s0, x0), (s1, x1)) = (w[0], w[1]);
            let n = self.steps(s0, s1, x0.abs().max(x1.abs()));
            for k in 1..=n {
                let t = k as f64 / n as f64;
                push(self.at(s0 + (s1 - s0) * t, x0 + (x1 - x0) * t));
            }
        }
    }

    /// The arrow round it: the right side from tail to tip and the left side back, or one half
    /// and the centre line back.
    fn outline(&self, s: &Sizes) -> Vec<P> {
        let len = self.len();
        let right = s.profile(len);
        let left: Vec<(f64, f64)> = right.iter().rev().map(|&(a, x)| (a, -x)).collect();
        let centre = [(0.0, 0.0), (len, 0.0)];
        let back = [(len, 0.0), (0.0, 0.0)];
        let mut out = Vec::new();
        match s.half {
            ArrowHalf::Whole => {
                self.edge(&right, &mut out);
                self.edge(&left, &mut out);
            }
            ArrowHalf::Right => {
                self.edge(&right, &mut out);
                self.edge(&back, &mut out);
            }
            ArrowHalf::Left => {
                self.edge(&centre, &mut out);
                self.edge(&left, &mut out);
            }
        }
        // Closed by the fill: the last point again on the first is left out.
        if out.len() > 1 && out.first().zip(out.last()).is_some_and(|(a, b)| dist(*a, *b) <= 1e-9) {
            out.pop();
        }
        out
    }
}

/// A straight arrow from `from` to `to`; empty where they are one point. A line shorter than its
/// heads is lengthened to hold them: back from its tip for one head at its end, on from its start
/// for one at its start, round its middle for two.
fn straight(from: P, to: P, s: &Sizes) -> Vec<P> {
    let len = dist(from, to);
    if len.is_nan() || len <= 1e-12 {
        return Vec::new();
    }
    let dir = mul(sub(to, from), 1.0 / len);
    let need = s.heads_length();
    let (from, len) = if len >= need {
        (from, len)
    } else {
        match s.heads {
            ArrowHeads::End => (sub(to, mul(dir, need)), need),
            ArrowHeads::Start => (from, need),
            ArrowHeads::Both => (sub(mul(add(from, to), 0.5), mul(dir, need / 2.0)), need),
        }
    };
    let from = add(from, mul((-dir.1, dir.0), s.offset));
    Spine::Segment { from, dir, len }.outline(s)
}

/// The circle through `a`, `b` and `c`: its centre and radius; `None` where they are in line.
fn circle(a: P, b: P, c: P) -> Option<(P, f64)> {
    let (ab, ac) = (sub(b, a), sub(c, a));
    let turn = ab.0 * ac.1 - ab.1 * ac.0;
    let (lb, lc) = (ab.0 * ab.0 + ab.1 * ab.1, ac.0 * ac.0 + ac.1 * ac.1);
    // In line (or two of them one point), however far apart they are.
    if turn.is_nan() || turn.abs() <= IN_LINE * (lb * lc).sqrt() {
        return None;
    }
    let ux = (ac.1 * lb - ab.1 * lc) / (2.0 * turn);
    let uy = (ab.0 * lc - ac.0 * lb) / (2.0 * turn);
    let centre = (a.0 + ux, a.1 + uy);
    let r = ux.hypot(uy);
    (centre.0.is_finite() && centre.1.is_finite() && r.is_finite()).then_some((centre, r))
}

/// A curved arrow from `from` through `via` to `to`, along the circle through them; straight
/// where they are in line, or where it turns less than half a circle between ends too close for
/// its heads. An offset widens its circle (narrows it when negative), whichever way it turns.
fn curved(from: P, via: P, to: P, s: &Sizes) -> Vec<P> {
    match arc(from, via, to, s) {
        Some(spine) => spine.outline(s),
        None => straight(from, to, s),
    }
}

/// The arc a curved arrow from `from` through `via` to `to` runs along (see [`curved`]); `None`
/// where it runs straight.
fn arc(from: P, via: P, to: P, s: &Sizes) -> Option<Spine> {
    use std::f64::consts::{PI, TAU};
    let (centre, r) = circle(from, via, to)?;
    let angle = |p: P| (p.1 - centre.1).atan2(p.0 - centre.0);
    let (a0, am, a1) = (angle(from), angle(via), angle(to));
    // The way round from `from` to `to` that passes `via`.
    let (to_end, to_via) = ((a1 - a0).rem_euclid(TAU), (am - a0).rem_euclid(TAU));
    let (turn, sweep) = if to_via <= to_end { (1.0, to_end) } else { (-1.0, TAU - to_end) };
    if sweep < PI && dist(from, to) < s.heads_length() {
        return None;
    }
    let radius = r + s.offset;
    if radius.is_nan() || radius <= 1e-9 {
        return None;
    }
    Some(Spine::Arc { centre, radius, start: a0, turn, len: sweep * radius })
}

/// The box an arrow from `from` through `via` to `to` keeps within, but for its widths and head
/// ([`reach`]): its arc's, or its line's where it runs straight.
fn curved_box(from: P, via: P, to: P, s: &Sizes) -> Extent {
    use std::f64::consts::FRAC_PI_2;
    let mut b = Extent::EMPTY;
    let mut put = |p: P| b.expand(Coord::new(p.0, p.1));
    match arc(from, via, to, s) {
        Some(Spine::Arc { centre, radius, start, turn, len }) => {
            let mut at = |a: f64| put((centre.0 + radius * a.cos(), centre.1 + radius * a.sin()));
            let end = start + turn * len / radius;
            at(start);
            at(end);
            // Where it passes due east, south, west or north of its centre: its furthest out.
            let (lo, hi) = if turn > 0.0 { (start, end) } else { (end, start) };
            let mut k = (lo / FRAC_PI_2).ceil();
            while k * FRAC_PI_2 <= hi && k <= (lo / FRAC_PI_2).ceil() + 4.0 {
                at(k * FRAC_PI_2);
                k += 1.0;
            }
        }
        _ => {
            put(from);
            put(to);
        }
    }
    b
}

/// What a stroke's arrows on one feature may still take: arrows and points drawn, and points
/// built (those not drawn too, and those built again for a shadow past the image), at most four
/// times as many.
struct Budget {
    arrows: usize,
    points: usize,
    built: usize,
    /// Whether an arrow was left out for want of it: once set, no more are built.
    capped: bool,
}

impl Budget {
    fn full() -> Self {
        Budget { arrows: MAX_ARROWS, points: MAX_ARROW_POINTS, built: 4 * MAX_ARROW_POINTS, capped: false }
    }
}

/// Where arrows are drawn: those whose ink (their points, grown by `pad`) meets `near`, but for
/// those meeting `but` (drawn already). `reach` is how far past its line's vertices an arrow may
/// reach, to skip those that can't meet `near` before building them. `filled`: an arrow paints
/// its inside, else only its outline.
struct Window<'a> {
    near: Extent,
    but: Option<&'a Extent>,
    reach: f64,
    pad: f64,
    filled: bool,
}

/// Whether the segment from `p` to `q` meets `e` (Liang–Barsky).
fn segment_meets(p: P, q: P, e: &Extent) -> bool {
    let (dx, dy) = (q.0 - p.0, q.1 - p.1);
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    for (d, lo, hi) in [(dx, e.min_x - p.0, e.max_x - p.0), (dy, e.min_y - p.1, e.max_y - p.1)] {
        if d == 0.0 {
            if lo > 0.0 || hi < 0.0 {
                return false;
            }
        } else {
            let (a, b) = if d > 0.0 { (lo / d, hi / d) } else { (hi / d, lo / d) };
            t0 = t0.max(a);
            t1 = t1.min(b);
            if t0 > t1 {
                return false;
            }
        }
    }
    true
}

/// The arrows along one run (a part of the line, device pixels), placed as QGIS places them
/// ([`LineArrow`]), each the points it is drawn through, given to `put` one at a time as built:
/// those `w` draws, while `budget` lasts.
fn arrows(run: &[P], a: &LineArrow, s: &Sizes, w: &Window<'_>, budget: &mut Budget, put: &mut dyn FnMut(Vec<P>)) {
    let n = run.len();
    let grown = |b: Extent, by: f64| Extent::new(b.min_x - by, b.min_y - by, b.max_x + by, b.max_y + by);
    let meets = |pts: &[P]| {
        let mut b = Extent::EMPTY;
        pts.iter().for_each(|p| b.expand(Coord::new(p.0, p.1)));
        grown(b, w.reach).intersects(&w.near)
    };
    let meets_curve = |po: P, pm: P, pd: P| grown(curved_box(po, pm, pd, s), w.reach).intersects(&w.near);
    // Takes an arrow built, drawing it where it shows; gives whether there is room for more.
    let mut take = |poly: Vec<P>| -> bool {
        if budget.capped {
            return false;
        }
        if poly.len() < 3 {
            return true;
        }
        // Built, so counted whether drawn or not: the work it took.
        if poly.len() > budget.built {
            budget.capped = true;
            return false;
        }
        budget.built -= poly.len();
        let mut b = Extent::EMPTY;
        poly.iter().filter(|p| p.0.is_finite() && p.1.is_finite()).for_each(|p| b.expand(Coord::new(p.0, p.1)));
        // Its outline, not only its box: an arrow along a diagonal passing by the image has a box
        // that meets it.
        let meets_ink = |e: &Extent| {
            let e = grown(*e, w.pad);
            let b = grown(b, w.pad);
            let within = e.contains(Coord::new(b.min_x, b.min_y)) && e.contains(Coord::new(b.max_x, b.max_y));
            // A filled arrow by its inside; one only outlined by its outline, which may pass
            // round the image.
            let paints = || {
                if w.filled {
                    crate::clip_ring(&poly, &e).len() >= 3
                } else {
                    poly.iter().zip(poly.iter().cycle().skip(1)).any(|(p, q)| segment_meets(*p, *q, &e))
                }
            };
            b.intersects(&e) && (within || paints())
        };
        if b.is_empty() || !meets_ink(&w.near) || w.but.is_some_and(meets_ink) {
            return true;
        }
        if budget.arrows == 0 || poly.len() > budget.points {
            budget.capped = true;
            return false;
        }
        budget.arrows -= 1;
        budget.points -= poly.len();
        put(poly);
        true
    };
    let (Some(&first), Some(&last)) = (run.first(), run.last()) else { return };
    match (a.curved, a.per_segment) {
        // Along the circle through the first, the middle (the one at n / 2, counting from 0: past
        // the centre for an even count) and the last vertex.
        (true, false) => {
            if let Some(&mid) = run.get(n / 2).filter(|_| n >= 3) {
                if meets_curve(first, mid, last) {
                    take(curved(first, mid, last, s));
                }
            } else if meets(&[first, last]) {
                take(straight(first, last, s));
            }
        }
        // Along the circle through each two segments in turn, a last one left alone straight.
        (true, true) => {
            for i in (0..n.saturating_sub(1)).step_by(2) {
                let room = if let Some(&[po, pm, pd]) = run.get(i..i + 3) {
                    !meets_curve(po, pm, pd) || take(curved(po, pm, pd, s))
                } else if let Some(&[po, pd]) = run.get(i..i + 2) {
                    !meets(&[po, pd]) || take(straight(po, pd, s))
                } else {
                    true
                };
                if !room {
                    break;
                }
            }
        }
        (false, true) => {
            for seg in run.windows(2) {
                if meets(seg) && !take(straight(seg[0], seg[1], s)) {
                    break;
                }
            }
        }
        // Straight from the first vertex to the last.
        (false, false) => {
            if meets(&[first, last]) {
                take(straight(first, last, s));
            }
        }
    }
}

/// How far from its line (points) an arrow of a stroke `width` points wide and shifted `offset`
/// points reaches: its widest and its head's length together (a short line is lengthened by it,
/// so a corner of its head reaches both past its end and to its side), the offset
/// and twice its outline's width (its mitred corners, at tiny-skia's default limit). A curved
/// arrow may bulge further, along the circle through the line's vertices ([`bulges`]).
pub(crate) fn reach(a: &LineArrow, width: f32, offset: f32) -> f32 {
    let widest = a.head_thickness.max(a.start_width / 2.0).max(a.end_width / 2.0);
    // Along and across at once: a short line's head reaches past its end and to its side.
    widest.hypot(a.head_length) + offset.abs() + 2.0 * width.max(0.0)
}

/// Whether one of `strokes`' arrows may bulge past its line's box: a curved one runs along a
/// circle through the line's vertices, which reaches past them. Within half a turn, the arc
/// stays within the box of those vertices grown by its longer side ([`bulge`]); one turning
/// further, through vertices nearly in line but out of order, may reach further still, and is
/// drawn when the line's grown box meets the view.
pub(crate) fn bulges(strokes: &[rustgis_map::LineStroke]) -> bool {
    strokes.iter().any(|s| s.arrow.is_some_and(|a| a.curved))
}

/// How far a curved arrow along a line whose box is `e` may bulge past it, in its units: its longer
/// side (see [`bulges`]).
pub(crate) fn bulge(e: &Extent) -> f64 {
    (e.max_x - e.min_x).max(e.max_y - e.min_y).max(0.0)
}

/// The box (device pixels) an arrow of a stroke `width` points wide and shifted `offset` points
/// puts ink in along `pts` (device pixels), as [`draw`] draws it, its outline's mitred corners
/// too; `None` for none.
pub(crate) fn ink(pts: &[(f64, f64)], a: &LineArrow, width: f32, offset: f32, ppp: f32) -> Option<Extent> {
    let s = Sizes::of(a, offset, ppp);
    let everywhere = Window { near: Extent::new(f64::MIN, f64::MIN, f64::MAX, f64::MAX), but: None, reach: 0.0, pad: 0.0, filled: true };
    let mut b = Extent::EMPTY;
    arrows(pts, a, &s, &everywhere, &mut Budget::full(), &mut |poly| {
        poly.iter().filter(|p| p.0.is_finite() && p.1.is_finite()).for_each(|p| b.expand(Coord::new(p.0, p.1)))
    });
    let outlined = a.outline.is_some_and(|o| o.a() > 0) && width > 0.0;
    let o = if outlined { 2.0 * f64::from((width * ppp).max(crate::MIN_STROKE_PX)) } else { 0.0 };
    (!b.is_empty()).then(|| Extent::new(b.min_x - o, b.min_y - o, b.max_x + o, b.max_y + o))
}

/// Whether an arrow of `fill` with a stroke `width` points wide shows anything: a fill or an
/// outline that shows.
pub(crate) fn shows(a: &LineArrow, fill: Rgba, width: f32) -> bool {
    fill.a() > 0 || a.outline.is_some_and(|o| o.a() > 0 && width > 0.0)
}

/// Draws a stroke's arrow (`a`) along each of `runs` (device pixels): filled in `fill`, outlined
/// `width` points wide in its outline's colour, `offset` points to the right of the line. `ppp` is
/// pixels per point. Each arrow is filled and outlined in turn, even-odd, as QGIS's fill symbol
/// draws it: one over another covers its outline, and a head narrower than the body leaves
/// their overlap open, as in QGIS.
///
/// Gives whether arrows that show were left out past [`MAX_ARROWS`].
pub(crate) fn draw(pm: &mut Canvas, runs: &[Run], a: &LineArrow, fill: Rgba, width: f32, offset: f32, ppp: f32) -> bool {
    if !shows(a, fill, width) {
        return false;
    }
    let s = Sizes::of(a, offset, ppp);
    let outline = a.outline.filter(|c| c.a() > 0 && width > 0.0);
    let reach = f64::from(reach(a, width, offset) * ppp) + 2.0;
    let stroke =
        Stroke { width: (width * ppp).max(crate::MIN_STROKE_PX), line_cap: LineCap::Butt, line_join: LineJoin::Miter, ..Stroke::default() };
    // How far an arrow's ink reaches past its points: its outline's mitred corners, and a pixel
    // of smoothing.
    let pad = (if outline.is_some() { 2.0 * f64::from(stroke.width) } else { 0.0 }) + 1.0;
    let image = Extent::new(0.0, 0.0, f64::from(pm.width()), f64::from(pm.height()));
    // As far past the image as a drop shadow reaches onto it.
    let past = pm.drawn_past();
    let padded = Extent::new(
        -f64::from(past.left),
        -f64::from(past.top),
        f64::from(pm.width()) + f64::from(past.right),
        f64::from(pm.height()) + f64::from(past.bottom),
    );
    // Far vertices of an arrow seen close up would be millions of pixels away, which the
    // rasteriser can't take: each is cut to a box round the image, the same inside it.
    let cut = reach + 16.0;
    let clip = Extent::new(padded.min_x - cut, padded.min_y - cut, padded.max_x + cut, padded.max_y + cut);
    let mut fill_one = |poly: Vec<P>| {
        let inside = poly.iter().all(|p| clip.contains(Coord::new(p.0, p.1)));
        let poly = if inside { poly } else { crate::clip_ring(&poly, &clip) };
        let mut pts = poly.iter().filter(|p| p.0.is_finite() && p.1.is_finite());
        let Some(p0) = pts.next() else { return };
        let mut pb = PathBuilder::new();
        pb.move_to(p0.0 as f32, p0.1 as f32);
        pts.for_each(|p| pb.line_to(p.0 as f32, p.1 as f32));
        pb.close();
        let Some(path) = pb.finish() else { return };
        if fill.a() > 0 {
            pm.fill_path(&path, &paint(fill, 1.0), FillRule::EvenOdd, Transform::identity(), None);
        }
        if let Some(o) = outline {
            pm.stroke_path(&path, &paint(o, 1.0), &stroke, Transform::identity(), None);
        }
    };
    // The image's arrows first, with all the room, as without a shadow; those past its edge, for
    // their shadow, with what's left.
    let filled = fill.a() > 0;
    let windows = [Window { near: image, but: None, reach, pad, filled }, Window { near: padded, but: Some(&image), reach, pad, filled }];
    let mut budget = Budget::full();
    for w in windows.iter().take(if past.is_none() { 1 } else { 2 }) {
        for run in runs {
            if budget.capped {
                break;
            }
            arrows(run.points(), a, &s, w, &mut budget, &mut fill_one);
        }
    }
    budget.capped
}

#[cfg(test)]
mod tests;
