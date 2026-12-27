//! Lines: direction, ends and angle.

use super::*;

/// Which way a line element runs across its box.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LineDir {
    /// Across the middle of the box, left to right.
    #[default]
    Horizontal,
    /// Down the middle of the box.
    Vertical,
    /// From the top-left corner to the bottom-right.
    Falling,
    /// From the bottom-left corner to the top-right.
    Rising,
}

impl LineDir {
    pub const ALL: [LineDir; 4] = [LineDir::Horizontal, LineDir::Vertical, LineDir::Falling, LineDir::Rising];

    pub fn code(self) -> &'static str {
        match self {
            LineDir::Horizontal => "horizontal",
            LineDir::Vertical => "vertical",
            LineDir::Falling => "falling",
            LineDir::Rising => "rising",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LineDir::Horizontal => "Horizontal",
            LineDir::Vertical => "Vertical",
            LineDir::Falling => "Diagonal ↘",
            LineDir::Rising => "Diagonal ↗",
        }
    }

    pub fn from_name(s: &str) -> Option<LineDir> {
        LineDir::ALL.into_iter().find(|v| v.code().eq_ignore_ascii_case(s.trim()))
    }

    /// The line's ends in a box (x, y, w, h).
    pub fn ends(self, (x, y, w, h): (f64, f64, f64, f64)) -> [(f64, f64); 2] {
        match self {
            LineDir::Horizontal => [(x, y + h / 2.0), (x + w, y + h / 2.0)],
            LineDir::Vertical => [(x + w / 2.0, y), (x + w / 2.0, y + h)],
            LineDir::Falling => [(x, y), (x + w, y + h)],
            LineDir::Rising => [(x, y + h), (x + w, y)],
        }
    }
}

/// Which ends of a line element carry an arrowhead: of the ends [`LineDir::ends`] gives, the
/// start is the first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LineHead {
    /// A plain line.
    #[default]
    None,
    /// An arrow pointing at its end.
    End,
    /// An arrow pointing at its start.
    Start,
    /// A head at both ends.
    Both,
}

impl LineHead {
    pub const ALL: [LineHead; 4] = [LineHead::None, LineHead::End, LineHead::Start, LineHead::Both];

    pub fn code(self) -> &'static str {
        match self {
            LineHead::None => "none",
            LineHead::End => "end",
            LineHead::Start => "start",
            LineHead::Both => "both",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LineHead::None => "None",
            LineHead::End => "At the end",
            LineHead::Start => "At the start",
            LineHead::Both => "Both ends",
        }
    }

    pub fn from_name(s: &str) -> Option<LineHead> {
        LineHead::ALL.into_iter().find(|v| v.code().eq_ignore_ascii_case(s.trim()))
    }
}

/// How far across (mm) a level or upright line's box is, to pick it up by.
pub const LINE_BOX_MM: f64 = 6.0;

/// A line's direction in degrees anticlockwise from pointing right (90 points up the page), from
/// its tail to its tip: towards its end, unless only its start has a head.
pub fn line_angle(r: (f64, f64, f64, f64), dir: LineDir, head: LineHead) -> f64 {
    let [a, b] = dir.ends(r);
    let (tail, tip) = if head == LineHead::Start { (b, a) } else { (a, b) };
    // The page's y grows downwards.
    (tail.1 - tip.1).atan2(tip.0 - tail.0).to_degrees()
}

/// A line's length (mm) in its box.
pub fn line_length(r: (f64, f64, f64, f64), dir: LineDir) -> f64 {
    let [a, b] = dir.ends(r);
    (b.0 - a.0).hypot(b.1 - a.1)
}

/// The box, direction and heads that draw a line `length` mm long at `angle` degrees (as
/// [`line_angle`]) centred on `center`. A single head moves to the end it must be at to keep
/// pointing that way; a nearly level or upright line gets a box [`LINE_BOX_MM`] across.
pub fn line_at_angle(center: (f64, f64), length: f64, angle: f64, head: LineHead) -> ((f64, f64, f64, f64), LineDir, LineHead) {
    line_along(center, finite_or(length, 10.0).clamp(MIN_ELEMENT_MM, 5000.0), angle, head)
}

/// [`line_at_angle`] for a length already known to be one a line can have, across a box's diagonal too.
fn line_along(center: (f64, f64), length: f64, angle: f64, head: LineHead) -> ((f64, f64, f64, f64), LineDir, LineHead) {
    let a = finite_or(angle, 0.0).to_radians();
    // From tail to tip, on the page.
    let (dx, dy) = (length * a.cos(), -length * a.sin());
    const LEVEL: f64 = 0.25;
    // `forward`: the tip is at the end the direction draws last.
    let (dir, forward) = if dy.abs() < LEVEL {
        (LineDir::Horizontal, dx >= 0.0)
    } else if dx.abs() < LEVEL {
        (LineDir::Vertical, dy >= 0.0)
    } else if (dx > 0.0) == (dy > 0.0) {
        (LineDir::Falling, dx > 0.0)
    } else {
        (LineDir::Rising, dx > 0.0)
    };
    let head = match head {
        LineHead::End | LineHead::Start => {
            if forward {
                LineHead::End
            } else {
                LineHead::Start
            }
        }
        h => h,
    };
    let (w, h) = match dir {
        LineDir::Horizontal => (dx.abs(), LINE_BOX_MM),
        LineDir::Vertical => (LINE_BOX_MM, dy.abs()),
        LineDir::Falling | LineDir::Rising => (dx.abs(), dy.abs()),
    };
    let (w, h) = (w.max(MIN_ELEMENT_MM), h.max(MIN_ELEMENT_MM));
    ((center.0 - w / 2.0, center.1 - h / 2.0, w, h), dir, head)
}

/// How many points a line's curve goes through, at least and at most.
pub const LINE_POINTS: (usize, usize) = (2, 32);

/// Rounding slack (mm) when comparing rebuilt curve point spacing against [`MIN_ELEMENT_MM`]:
/// points placed at the exact minimum distance can come back slightly closer from their box
/// fractions.
pub const CURVE_POINT_TOL_MM: f64 = 1e-9;

/// Holds a curve's points read from a file to what a command gives: finite, inside the box, no two
/// in a row at one place, and no more than [`LINE_POINTS`]; fewer than it needs leave a straight line.
/// Whether any was changed or left out.
pub(super) fn clamp_line_points(points: &mut Vec<(f64, f64)>) -> bool {
    let given = points.clone();
    points.retain(|(u, v)| u.is_finite() && v.is_finite());
    for (u, v) in points.iter_mut() {
        (*u, *v) = (u.clamp(0.0, 1.0), v.clamp(0.0, 1.0));
    }
    // Closer than this, the curve's arithmetic between two is lost to rounding.
    points.dedup_by(|b, a| (b.0 - a.0).hypot(b.1 - a.1) < 1e-9);
    points.truncate(LINE_POINTS.1);
    if points.len() < LINE_POINTS.0 {
        points.clear();
    }
    *points != given
}

type P = (f64, f64);

/// The cubic Bézier pieces of the centripetal Catmull-Rom curve through `points`, which passes
/// through each of them and doesn't loop or overshoot between two close ones: C. Yuksel, S. Schaefer
/// and J. Keyser, "Parameterization and Applications of Catmull-Rom Curves", Computer-Aided Design
/// 43(7), 2011, with each piece's control points those of the same cubic written as a Bézier curve.
fn curve_pieces(points: &[P]) -> Vec<[P; 4]> {
    // The parameter's step between two points: the square root of their distance.
    let step = |a: P, b: P| (b.0 - a.0).hypot(b.1 - a.1).sqrt();
    let mut pts = points.to_vec();
    pts.dedup();
    // The control point beside `p`, which has `before` on its other side and `next` along the piece.
    let control = |before: Option<P>, p: P, next: P| {
        let Some(before) = before else { return p };
        let (a, b) = (step(before, p), step(p, next));
        let at = |o: f64, p: f64, n: f64| (a * a * n - b * b * o + (2.0 * a * a + 3.0 * a * b + b * b) * p) / (3.0 * a * (a + b));
        (at(before.0, p.0, next.0), at(before.1, p.1, next.1))
    };
    (1..pts.len())
        .map(|i| {
            let (p, q) = (pts[i - 1], pts[i]);
            [p, control(i.checked_sub(2).map(|j| pts[j]), p, q), control(pts.get(i + 1).copied(), q, p), q]
        })
        .collect()
}

/// The pieces of a curve as one line of short steps, about half a millimetre each at `per_mm` units
/// to a millimetre.
fn flattened(pieces: &[[P; 4]], per_mm: f64) -> Vec<P> {
    let mut out: Vec<P> = pieces.first().map(|p| p[0]).into_iter().collect();
    for [a, b, c, d] in pieces {
        let along: f64 = [(a, b), (b, c), (c, d)].iter().map(|(p, q)| (q.0 - p.0).hypot(q.1 - p.1)).sum();
        let steps = (along / per_mm / 0.5).ceil().clamp(16.0, 512.0) as usize;
        out.extend((1..=steps).map(|i| {
            let t = i as f64 / steps as f64;
            let s = 1.0 - t;
            let at = |a: f64, b: f64, c: f64, d: f64| s * s * s * a + 3.0 * s * s * t * b + 3.0 * s * t * t * c + t * t * t * d;
            (at(a.0, b.0, c.0, d.0), at(a.1, b.1, c.1, d.1))
        }));
    }
    out
}

/// The box (x, y, w, h) of the curve through `points` (mm on the page), and the points 0..1 across
/// it, as a line element keeps them. A side the curve barely crosses is [`LINE_BOX_MM`] across, as a
/// level line's is.
pub fn curve_box(points: &[P]) -> ((f64, f64, f64, f64), Vec<P>) {
    let curve = flattened(&curve_pieces(points), 1.0);
    let side = |of: fn(&P) -> f64| {
        let (lo, hi) = curve.iter().map(of).fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)));
        let size = (hi - lo).max(LINE_BOX_MM);
        ((lo + hi - size) / 2.0, size)
    };
    let ((x, w), (y, h)) = (side(|p| p.0), side(|p| p.1));
    let across = points.iter().map(|p| (((p.0 - x) / w).clamp(0.0, 1.0), ((p.1 - y) / h).clamp(0.0, 1.0))).collect();
    ((x, y, w, h), across)
}

/// The straight line from the start to the end of the curve through `points` across the box `r`: its
/// box, direction and heads, each at the end it was at. `None` when they are at one place. Within a
/// quarter of a millimetre of level or upright it is made so, as [`line_at_angle`] does, which moves
/// each end by an eighth at most and gives it a box wide enough to pick up.
pub fn curve_straight(
    points: &[P],
    (x, y, w, h): (f64, f64, f64, f64),
    head: LineHead,
) -> Option<((f64, f64, f64, f64), LineDir, LineHead)> {
    let at = |p: &P| (x + p.0 * w, y + p.1 * h);
    let (a, b) = (at(points.first()?), at(points.last()?));
    let length = (b.0 - a.0).hypot(b.1 - a.1);
    let (tail, tip) = if head == LineHead::Start { (b, a) } else { (a, b) };
    let angle = (tail.1 - tip.1).atan2(tip.0 - tail.0).to_degrees();
    let center = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    (length >= MIN_ELEMENT_MM - CURVE_POINT_TOL_MM).then(|| line_along(center, length, angle, head))
}

/// A curved line as it is drawn: its shaft, and each head's tip with the way it points (a unit
/// vector), `head_len` long.
pub struct CurveDrawn {
    pub shaft: Vec<P>,
    pub heads: Vec<(P, P)>,
    pub head_len: f64,
}

/// The curve through a line element's `points` in its box `r`, at `per_mm` units to a millimetre: a
/// head follows the curve's direction at its end and, as a straight line's, grows with the line's
/// width (points) but never past 40% of its length, with the shaft stopping inside it.
pub fn curve_drawn(points: &[P], (x, y, w, h): (f64, f64, f64, f64), per_mm: f64, width: f64, head: LineHead) -> CurveDrawn {
    let placed: Vec<P> = points.iter().map(|(u, v)| (x + u * w, y + v * h)).collect();
    let pieces = curve_pieces(&placed);
    let mut shaft = flattened(&pieces, per_mm);
    let (at_start, at_end) = (matches!(head, LineHead::Start | LineHead::Both), matches!(head, LineHead::End | LineHead::Both));
    let len: f64 = shaft.windows(2).map(|s| (s[1].0 - s[0].0).hypot(s[1].1 - s[0].1)).sum();
    let count = f64::from(u8::from(at_start) + u8::from(at_end));
    let head_len = if count == 0.0 { 0.0 } else { ((6.0 + 2.5 * width) / PT_PER_MM * per_mm).min(len * 0.4 / count) };
    // Towards `tip` from the nearest of a piece's other points, which its tangent there goes through.
    let towards = |tip: P, others: [P; 3]| {
        others.iter().map(|o| (tip.0 - o.0, tip.1 - o.1)).find(|d| d.0.hypot(d.1) > 1e-9 * per_mm).map(|d| {
            let n = d.0.hypot(d.1);
            (tip, (d.0 / n, d.1 / n))
        })
    };
    let mut heads = Vec::new();
    if at_start && let Some([a, b, c, d]) = pieces.first() {
        heads.extend(towards(*a, [*b, *c, *d]));
        shaft.reverse();
        shorten(&mut shaft, head_len * 0.8);
        shaft.reverse();
    }
    if at_end && let Some([a, b, c, d]) = pieces.last() {
        heads.extend(towards(*d, [*c, *b, *a]));
        shorten(&mut shaft, head_len * 0.8);
    }
    CurveDrawn { shaft, heads, head_len }
}

/// Takes `by` off the end of a line, measured along it.
fn shorten(line: &mut Vec<P>, mut by: f64) {
    while let [.., a, b] = line[..] {
        let len = (b.0 - a.0).hypot(b.1 - a.1);
        line.pop();
        if len > by {
            let t = by / len;
            line.push((b.0 + (a.0 - b.0) * t, b.1 + (a.1 - b.1) * t));
            return;
        }
        by -= len;
    }
}
