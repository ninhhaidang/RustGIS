//! Snap targets worked out from shapes rather than stored in them (#4876): the middle of an edge,
//! where two edges cross, the center and quadrant points of a circle, a polygon's centroid. All in
//! map coordinates, and every result is finite or left out. Snapping asks on every pointer move, so
//! each piece is bounded: crossings look at [`MAX_EDGES_IN_REACH`] edges, a circle has
//! [`CIRCLE_POINTS`] points.

use rustgis_geom::Coord;

/// The most edges within reach of the pointer that are tested against each other for crossings
/// (at most 32,640 pairs). With more, that query finds no crossing; the other targets still work.
pub(super) const MAX_EDGES_IN_REACH: usize = 256;

/// A ring with a count of points outside this is never taken for a circle.
pub(super) const CIRCLE_POINTS: std::ops::RangeInclusive<usize> = 16..=4096;

/// How far a ring's points may lie from their mean distance to its center, as a fraction of it.
const ROUND: f64 = 1e-3;

/// The edges within the snapping tolerance of the pointer, for finding where two cross.
pub(super) struct Reach {
    pointer: Coord,
    tolerance: f64,
    edges: Vec<(Coord, Coord)>,
    /// More edges than [`MAX_EDGES_IN_REACH`]: no crossing is looked for.
    over: bool,
}

impl Reach {
    pub(super) fn new(pointer: Coord, tolerance: f64) -> Reach {
        Reach { pointer, tolerance, edges: Vec::new(), over: false }
    }

    /// Keeps the edge `a`-`b` when it passes within the tolerance of the pointer.
    pub(super) fn add(&mut self, a: Coord, b: Coord) {
        // Not the edge's box: a long diagonal's box holds the pointer from far away.
        let apart = nearest_on(a, b, self.pointer);
        if self.over || apart.is_nan() || apart > self.tolerance * self.tolerance {
            return;
        }
        if self.edges.len() >= MAX_EDGES_IN_REACH {
            self.over = true;
            self.edges = Vec::new();
        } else {
            self.edges.push((a, b));
        }
    }

    /// Calls `visit` with each place two of the edges kept cross.
    pub(super) fn crossings(&self, mut visit: impl FnMut(Coord)) {
        for (i, (a, b)) in self.edges.iter().enumerate() {
            for (c, d) in self.edges.iter().skip(i + 1) {
                // Edges that share an end meet at a vertex, which the vertex target already gives.
                if a == c || a == d || b == c || b == d {
                    continue;
                }
                if let Some(at) = cross(*a, *b, *c, *d) {
                    visit(at);
                }
            }
        }
    }
}

/// Where the segments `a`-`b` and `c`-`d` cross, if they do: not parallel, within both.
fn cross(a: Coord, b: Coord, c: Coord, d: Coord) -> Option<Coord> {
    let (r, s) = ((b.x - a.x, b.y - a.y), (d.x - c.x, d.y - c.y));
    let turn = |u: (f64, f64), v: (f64, f64)| u.0 * v.1 - u.1 * v.0;
    let den = turn(r, s);
    if !den.is_finite() || den.abs() <= 1e-12 * r.0.hypot(r.1) * s.0.hypot(s.1) {
        return None;
    }
    let q = (c.x - a.x, c.y - a.y);
    let (t, u) = (turn(q, s) / den, turn(q, r) / den);
    if !((0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u)) {
        return None;
    }
    let at = Coord::new(a.x + t * r.0, a.y + t * r.1);
    (at.x.is_finite() && at.y.is_finite()).then_some(at)
}

/// The squared distance between two places.
pub(super) fn d2(a: Coord, b: Coord) -> f64 {
    (a.x - b.x).powi(2) + (a.y - b.y).powi(2)
}

/// The squared distance from `p` to the segment `a`-`b`.
fn nearest_on(a: Coord, b: Coord, p: Coord) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 { (((p.x - a.x) * dx + (p.y - a.y) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
    d2(Coord::new(a.x + t * dx, a.y + t * dy), p)
}

/// The middle of the segment `a`-`b`.
pub(super) fn middle(a: Coord, b: Coord) -> Coord {
    Coord::new(a.x / 2.0 + b.x / 2.0, a.y / 2.0 + b.y / 2.0)
}

/// The signed area and the centroid of a ring (closed or not), from its first point.
fn ring_area(ring: &[Coord]) -> Option<(f64, Coord)> {
    let o = *ring.first()?;
    let (mut twice, mut cx, mut cy) = (0.0, 0.0, 0.0);
    for (i, p) in ring.iter().enumerate() {
        let q = ring.get((i + 1) % ring.len())?;
        let (px, py, qx, qy) = (p.x - o.x, p.y - o.y, q.x - o.x, q.y - o.y);
        let w = px * qy - qx * py;
        twice += w;
        cx += (px + qx) * w;
        cy += (py + qy) * w;
    }
    let area = twice / 2.0;
    let at = Coord::new(o.x + cx / (6.0 * area), o.y + cy / (6.0 * area));
    (area.is_finite() && area != 0.0 && at.x.is_finite() && at.y.is_finite()).then_some((area, at))
}

/// The centroid of a polygon: its outer ring (the first) less its holes. `None` when it has no
/// area.
pub(super) fn centroid(rings: &[Vec<Coord>]) -> Option<Coord> {
    let (outer, holes) = rings.split_first()?;
    let (area, at) = ring_area(outer)?;
    let (mut total, mut x, mut y) = (area.abs(), at.x * area.abs(), at.y * area.abs());
    for hole in holes {
        if let Some((a, c)) = ring_area(hole) {
            total -= a.abs();
            x -= c.x * a.abs();
            y -= c.y * a.abs();
        }
    }
    let at = Coord::new(x / total, y / total);
    (total.is_finite() && total > 0.0 && at.x.is_finite() && at.y.is_finite()).then_some(at)
}

/// The center and radius of a ring that is a circle on the map: [`CIRCLE_POINTS`] points, each
/// within a thousandth of the mean distance from its fitted center, none far round the center from
/// the next, and going once round it (a square, a triangle, a sliver, or a ring that winds twice is
/// not a circle). A few points spread round the ring turn most rings down before it is walked.
pub(super) fn circle(ring: &[Coord]) -> Option<(Coord, f64)> {
    // Reject rings that are too short or far larger than any circle before scanning for duplicates.
    if ring.len() < *CIRCLE_POINTS.start() || ring.len() > *CIRCLE_POINTS.end() + 1 {
        return None;
    }
    let deduped: Vec<Coord>;
    let ring = if ring.windows(2).any(|w| w.first() == w.get(1)) {
        let mut unique = ring.to_vec();
        unique.dedup();
        deduped = unique;
        deduped.as_slice()
    } else {
        ring
    };
    let ring = match (ring.first(), ring.last()) {
        (Some(f), Some(l)) if ring.len() > 1 && f == l => ring.get(..ring.len() - 1)?,
        _ => ring,
    };
    let n = ring.len();
    if !CIRCLE_POINTS.contains(&n) || ring.iter().any(|p| !(p.x.is_finite() && p.y.is_finite())) {
        return None;
    }
    // The circle through three points a third of the way round, which the ring's points near.
    let at = |k: usize| ring.get(k * n / 24).copied();
    let (c0, r0) = through(at(0)?, at(8)?, at(16)?)?;
    if (0..24).any(|k| at(k).is_none_or(|p| (d2(p, c0).sqrt() - r0).abs() > 10.0 * ROUND * r0)) {
        return None;
    }
    let center = fit_center(ring, c0, r0)?;
    let mean = ring.iter().map(|p| d2(*p, center).sqrt()).sum::<f64>() / n as f64;
    if !(mean.is_finite() && mean > 0.0) {
        return None;
    }
    let mut turned = 0.0;
    for (p, q) in ring.iter().zip(ring.iter().cycle().skip(1)) {
        let (u, v) = ((p.x - center.x, p.y - center.y), (q.x - center.x, q.y - center.y));
        let (dot, turn) = (u.0 * v.0 + u.1 * v.1, u.0 * v.1 - u.1 * v.0);
        if (d2(*p, center).sqrt() - mean).abs() > ROUND * mean || dot <= 0.0 || turn.abs() > dot {
            return None;
        }
        turned += turn.atan2(dot);
    }
    ((turned.abs() - std::f64::consts::TAU).abs() < 1e-2).then_some((center, mean))
}

/// The center and radius of the circle through three places, if they are not in a line.
fn through(a: Coord, b: Coord, c: Coord) -> Option<(Coord, f64)> {
    // From `a`, so that places far from the origin lose nothing to the squares.
    let ((bx, by), (cx, cy)) = ((b.x - a.x, b.y - a.y), (c.x - a.x, c.y - a.y));
    let (sb, sc) = (bx * bx + by * by, cx * cx + cy * cy);
    let den = 2.0 * (bx * cy - by * cx);
    let (ux, uy) = ((cy * sb - by * sc) / den, (bx * sc - cx * sb) / den);
    let r = ux.hypot(uy);
    (den != 0.0 && r.is_finite() && r > 0.0).then_some((Coord::new(a.x + ux, a.y + uy), r))
}

/// Fits a circle center to `ring` by linear least squares around the initial estimate `(c0, r0)`.
/// Unlike `ring_area`, this stays centered even when vertices are unevenly spaced around the ring.
fn fit_center(ring: &[Coord], c0: Coord, r0: f64) -> Option<Coord> {
    if ring.len() < 3 || !(r0.is_finite() && r0 > 0.0) {
        return None;
    }
    let n = ring.len() as f64;
    let (mut su, mut sv, mut sr) = (0.0, 0.0, 0.0);
    for p in ring {
        let (u, v) = ((p.x - c0.x) / r0, (p.y - c0.y) / r0);
        su += u;
        sv += v;
        sr += u * u + v * v - 1.0;
    }
    let (mu, mv, mr) = (su / n, sv / n, sr / n);
    let (mut sxx, mut sxy, mut syy, mut sxr, mut syr) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for p in ring {
        let (u, v) = ((p.x - c0.x) / r0, (p.y - c0.y) / r0);
        let (du, dv) = (u - mu, v - mv);
        let dr = (u * u + v * v - 1.0) - mr;
        sxx += du * du;
        sxy += du * dv;
        syy += dv * dv;
        sxr += du * dr;
        syr += dv * dr;
    }
    let det = sxx * syy - sxy * sxy;
    if !(det.is_finite() && sxx > 0.0 && syy > 0.0 && det > 1e-12 * sxx * syy) {
        return None;
    }
    let dx = 0.5 * (syy * sxr - sxy * syr) / det * r0;
    let dy = 0.5 * (sxx * syr - sxy * sxr) / det * r0;
    let center = Coord::new(c0.x + dx, c0.y + dy);
    (center.x.is_finite() && center.y.is_finite()).then_some(center)
}

/// The points east, north, west and south of `center` on a circle of `radius`.
pub(super) fn quadrants(center: Coord, radius: f64) -> [Coord; 4] {
    [
        Coord::new(center.x + radius, center.y),
        Coord::new(center.x, center.y + radius),
        Coord::new(center.x - radius, center.y),
        Coord::new(center.x, center.y - radius),
    ]
}

/// How far a circle's quadrant point can lie outside its vertices' bounding box: each step turns at
/// most 45° (`turn.abs() <= dot`), so a vertex sits within 22.5° of each axis and every point stays
/// within [`ROUND`] of the radius.
pub(super) fn quadrant_reach(width: f64, height: f64) -> f64 {
    let span = width.min(height);
    if span.is_finite() && span > 0.0 {
        // Worst-case overshoot over the smallest axis span:
        // (1 - (1 - ROUND) * cos(PI/8)) / (2 * (1 - ROUND) * cos(PI/8)) ≈ 0.0417.
        span * 0.05
    } else {
        0.0
    }
}

/// A bound on [`quadrant_reach`] that grows with the box: at least it for every box, and no smaller
/// for a box around another, so an index of boxes can ask it of the boxes around several. Unlike
/// [`quadrant_reach`], an infinite span gives an infinite reach on purpose: a box rounded outward
/// to infinity still reaches every place its finite box did.
pub(super) fn quadrant_reach_bound(width: f64, height: f64) -> f64 {
    let span = width.min(height);
    if span > 0.0 { span * 0.05 } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ring(n: usize, r: f64, at: (f64, f64)) -> Vec<Coord> {
        let mut v: Vec<Coord> = (0..n)
            .map(|i| {
                let a = i as f64 * std::f64::consts::TAU / n as f64;
                Coord::new(at.0 + r * a.cos(), at.1 + r * a.sin())
            })
            .collect();
        v.push(v[0]);
        v
    }

    #[test]
    fn a_round_ring_is_a_circle_and_other_shapes_are_not() {
        let (c, r) = circle(&ring(64, 10., (5., 7.))).unwrap();
        assert!((c.x - 5.).abs() < 1e-9 && (c.y - 7.).abs() < 1e-9 && (r - 10.).abs() < 1e-9, "{c:?} {r}");
        assert!(circle(&ring(12, 10., (0., 0.))).is_none(), "too few points");
        assert!(circle(&ring(5000, 10., (0., 0.))).is_none(), "too many points");
        let square: Vec<Coord> = [(0., 0.), (9., 0.), (9., 9.), (0., 9.), (0., 0.)].map(|(x, y)| Coord::new(x, y)).to_vec();
        assert!(circle(&square).is_none());
        let ellipse: Vec<Coord> = ring(64, 10., (0., 0.)).iter().map(|p| Coord::new(p.x * 1.5, p.y)).collect();
        assert!(circle(&ellipse).is_none());
        let mut bad = ring(64, 10., (0., 0.));
        bad[3] = Coord::new(f64::NAN, 0.);
        assert!(circle(&bad).is_none());
        assert!(circle(&[]).is_none() && circle(&[Coord::new(0., 0.)]).is_none());
    }

    #[test]
    fn a_ring_that_winds_twice_is_no_circle() {
        let mut twice = ring(64, 10., (0., 0.));
        twice.pop();
        twice.extend(twice.clone());
        twice.push(twice[0]);
        assert_eq!(twice.len(), 129);
        assert!(circle(&twice).is_none());
        assert!(circle(&ring(128, 10., (0., 0.))).is_some());
    }

    #[test]
    fn a_round_ring_with_repeated_consecutive_points_is_still_a_circle() {
        // Repeating the starting vertex enough times to land on index n/3 still resolves the circle.
        let base = ring(24, 10., (5., 7.));
        let mut repeated = vec![base[0]; 12];
        repeated.extend_from_slice(&base);
        let (c, r) = circle(&repeated).expect("consecutive duplicates should not reject a circle");
        assert!((c.x - 5.).abs() < 1e-9 && (c.y - 7.).abs() < 1e-9 && (r - 10.).abs() < 1e-9, "{c:?} {r}");
        // A ring with fewer than 16 distinct points stays rejected even when padded with duplicates.
        let short = ring(15, 10., (0., 0.));
        let mut padded = vec![short[0]; 3];
        padded.extend_from_slice(&short);
        assert!(circle(&padded).is_none());
    }

    #[test]
    fn an_unevenly_spaced_round_ring_is_still_a_circle() {
        let angles: [f64; 16] = [0., 30., 60., 90., 120., 150., 180., 210., 240., 255., 270., 285., 300., 315., 330., 345.];
        let mut pts: Vec<Coord> = angles
            .iter()
            .map(|deg| {
                let rad = deg.to_radians();
                Coord::new(50. + 1000. * rad.cos(), -25. + 1000. * rad.sin())
            })
            .collect();
        pts.push(pts[0]);
        let (c, r) = circle(&pts).expect("unevenly spaced points on a circle should still match");
        assert!((c.x - 50.).abs() < 1e-9 && (c.y + 25.).abs() < 1e-9 && (r - 1000.).abs() < 1e-9, "{c:?} {r}");
    }

    #[test]
    fn a_polygon_centroid_leaves_out_its_holes() {
        let square = |x: f64, y: f64, s: f64| {
            vec![Coord::new(x, y), Coord::new(x + s, y), Coord::new(x + s, y + s), Coord::new(x, y + s), Coord::new(x, y)]
        };
        let c = centroid(&[square(0., 0., 10.)]).unwrap();
        assert!((c.x - 5.).abs() < 1e-12 && (c.y - 5.).abs() < 1e-12);
        // A hole toward the lower left pulls the centroid to the upper right.
        let c = centroid(&[square(0., 0., 10.), square(1., 1., 4.)]).unwrap();
        assert!(c.x > 5. && c.y > 5. && (c.x - c.y).abs() < 1e-9, "{c:?}");
        assert!(centroid(&[vec![Coord::new(0., 0.), Coord::new(1., 1.), Coord::new(2., 2.), Coord::new(0., 0.)]]).is_none(), "no area");
        assert!(centroid(&[]).is_none());
    }

    #[test]
    fn two_segments_cross_once_or_not_at_all() {
        let p = |x: f64, y: f64| Coord::new(x, y);
        assert_eq!(cross(p(0., 0.), p(10., 10.), p(0., 10.), p(10., 0.)), Some(p(5., 5.)));
        assert!(cross(p(0., 0.), p(1., 0.), p(0., 1.), p(1., 1.)).is_none(), "parallel");
        assert!(cross(p(0., 0.), p(4., 0.), p(2., 0.), p(8., 0.)).is_none(), "collinear");
        assert!(cross(p(0., 0.), p(1., 1.), p(5., 0.), p(5., 9.)).is_none(), "apart");
        assert!(cross(p(0., 0.), p(1e308, 1e308), p(0., 1e308), p(1e308, -1e308)).is_none(), "overflow");
    }
}
