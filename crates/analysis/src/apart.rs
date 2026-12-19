//! Simplify's Preserve Topology (#4522). Douglas–Peucker takes each ring on its own, so a
//! simplified segment can cross another ring, or sweep over one so that a part, a hole or a
//! neighbouring feature ends up inside another. Here the vertices it took away are put back, one
//! at a time, where a simplified segment would do that: the vertex farthest from the segment, as
//! JTS's TopologyPreservingSimplifier does, until no segment does. A vertex at the same place as
//! one of another ring (a border or corner two rings share) is kept, so it stays on both sides.
//! Everything is in the analysis plane; what is kept is said as a mask over each ring's vertices.

use geo::kernels::{Kernel, Orientation, RobustKernel};
use geo::{Coord, MultiPolygon};
use std::collections::HashMap;

/// Why keeping the rings apart stopped before it was done.
#[derive(Debug, PartialEq)]
pub(crate) enum Halt {
    /// The work allowed ran out.
    Work,
    /// The run was cancelled.
    Cancelled,
    /// Not enough memory for what it holds.
    Memory,
}

/// The work keeping rings apart may still do (vertices and boxes looked at), looking at the cancel
/// flag as it goes.
pub(crate) struct Budget {
    left: usize,
    pace: crate::control::Pace,
}

impl Budget {
    pub(crate) fn new(left: usize) -> Budget {
        Budget { left, pace: crate::control::Pace::default() }
    }

    pub(crate) fn spend(&mut self, n: usize) -> Result<(), Halt> {
        self.left = self.left.checked_sub(n).ok_or(Halt::Work)?;
        if self.pace.stop(n) { Err(Halt::Cancelled) } else { Ok(()) }
    }
}

/// A ring's vertices before simplifying, which of them are kept, and the box around them.
#[derive(Clone, Debug)]
struct Ring {
    at: Vec<Coord<f64>>,
    keep: Vec<bool>,
    /// The indices kept, in order.
    kept: Vec<usize>,
    bbox: [f64; 4],
}

impl Ring {
    fn new(at: Vec<Coord<f64>>, keep: Vec<bool>) -> Result<Ring, Halt> {
        let bbox = bbox_of(&at);
        let mut ring = Ring { at, keep, kept: Vec::new(), bbox };
        ring.rebuild_kept()?;
        Ok(ring)
    }

    /// Lists the indices kept again, from the mask, in one pass.
    fn rebuild_kept(&mut self) -> Result<(), Halt> {
        let count = self.keep.iter().filter(|k| **k).count();
        self.kept.clear();
        self.kept.try_reserve_exact(count).map_err(|_| Halt::Memory)?;
        self.kept.extend(self.keep.iter().enumerate().filter(|(_, k)| **k).map(|(i, _)| i));
        Ok(())
    }

    fn put_back(&mut self, k: usize) {
        if let Some(slot) = self.keep.get_mut(k)
            && !*slot
        {
            *slot = true;
            let at = self.kept.partition_point(|&i| i < k);
            self.kept.insert(at, k);
        }
    }
}

/// A polygon feature's rings (each part's exterior, then its holes), before simplifying, with what
/// is kept of them.
#[derive(Clone, Debug)]
pub(crate) struct Shape {
    rings: Vec<Ring>,
    /// How many rings each part has, its exterior first.
    parts: Vec<usize>,
    /// The box around its vertices: min x, min y, max x, max y.
    pub(crate) bbox: [f64; 4],
}

/// A copy of `src`, or [`Halt::Memory`] when there isn't room for it.
fn try_copy<T: Clone>(src: &[T]) -> Result<Vec<T>, Halt> {
    let mut v = Vec::new();
    v.try_reserve_exact(src.len()).map_err(|_| Halt::Memory)?;
    v.extend_from_slice(src);
    Ok(v)
}

/// `n` copies of `value`, or [`Halt::Memory`] when there isn't room for them.
fn try_filled(n: usize, value: bool) -> Result<Vec<bool>, Halt> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| Halt::Memory)?;
    v.resize(n, value);
    Ok(v)
}

/// The same coordinate but for its round trip through longitude/latitude and back (about 1e-9 of
/// a plane unit near the equator, a relative 1e-15 or so further out): far less apart than two
/// vertices of a ring.
fn same(a: Coord<f64>, b: Coord<f64>) -> bool {
    let near = |x: f64, y: f64| (x - y).abs() <= (1e-11 * x.abs().max(y.abs())).max(1e-6);
    near(a.x, b.x) && near(a.y, b.y)
}

/// The box around `coords`; NaN coordinates are passed over.
fn bbox_of(coords: &[Coord<f64>]) -> [f64; 4] {
    coords.iter().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |b, c| {
        [b[0].min(c.x), b[1].min(c.y), b[2].max(c.x), b[3].max(c.y)]
    })
}

/// Whether two boxes share a point.
pub(crate) fn touch(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3]
}

fn rings_of(m: &MultiPolygon<f64>) -> impl Iterator<Item = &geo::LineString<f64>> {
    m.0.iter().flat_map(|p| std::iter::once(p.exterior()).chain(p.interiors()))
}

fn parts_of(m: &MultiPolygon<f64>) -> Vec<usize> {
    m.0.iter().map(|p| 1 + p.interiors().len()).collect()
}

impl Shape {
    /// `before` with every vertex kept; [`Halt::Memory`] when there isn't room for its copy.
    pub(crate) fn whole(before: &MultiPolygon<f64>) -> Result<Shape, Halt> {
        let mut rings = Vec::new();
        rings.try_reserve_exact(rings_of(before).count()).map_err(|_| Halt::Memory)?;
        for r in rings_of(before) {
            rings.push(Ring::new(try_copy(&r.0)?, try_filled(r.0.len(), true)?)?);
        }
        Ok(Shape::from_rings(rings, parts_of(before)))
    }

    /// `after` as `before` with vertices taken away, ring by ring; `None` when it isn't (a part or
    /// ring more or less, or a vertex not among its ring's before, in order). Each vertex of
    /// `after` is its ring's vertex at the same place, the exact one where a vertex a hair away
    /// comes first (a closing vertex after one 1e-7 from it). [`Halt::Memory`] when there isn't
    /// room for its copy.
    pub(crate) fn new(before: &MultiPolygon<f64>, after: &MultiPolygon<f64>) -> Result<Option<Shape>, Halt> {
        if before.0.len() != after.0.len() || before.0.iter().zip(&after.0).any(|(b, a)| b.interiors().len() != a.interiors().len()) {
            return Ok(None);
        }
        let mut rings = Vec::new();
        rings.try_reserve_exact(rings_of(before).count()).map_err(|_| Halt::Memory)?;
        for (rb, ra) in rings_of(before).zip(rings_of(after)) {
            let mut keep = try_filled(rb.0.len(), false)?;
            let mut next = 0;
            for c in &ra.0 {
                let near = |i: &usize| rb.0.get(*i).is_some_and(|b| same(*b, *c));
                let Some(first) = (next..rb.0.len()).find(near) else { return Ok(None) };
                let i = (first..rb.0.len()).take_while(near).find(|&i| rb.0.get(i) == Some(c)).unwrap_or(first);
                if let Some(k) = keep.get_mut(i) {
                    *k = true;
                }
                next = i + 1;
            }
            rings.push(Ring::new(try_copy(&rb.0)?, keep)?);
        }
        Ok(Some(Shape::from_rings(rings, parts_of(before))))
    }

    fn from_rings(rings: Vec<Ring>, parts: Vec<usize>) -> Shape {
        let bbox = rings.iter().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |b, r| {
            [b[0].min(r.bbox[0]), b[1].min(r.bbox[1]), b[2].max(r.bbox[2]), b[3].max(r.bbox[3])]
        });
        Shape { rings, parts, bbox }
    }

    /// The rings as kept, in the analysis plane.
    pub(crate) fn kept_plane(&self) -> MultiPolygon<f64> {
        let mut rings = self.rings.iter().map(|r| geo::LineString::new(r.kept.iter().filter_map(|&i| r.at.get(i).copied()).collect()));
        MultiPolygon::new(
            self.parts
                .iter()
                .map(|&n| {
                    let mut part = rings.by_ref().take(n);
                    let outer = part.next().unwrap_or_else(|| geo::LineString::new(Vec::new()));
                    geo::Polygon::new(outer, part.collect())
                })
                .collect(),
        )
    }

    /// Which vertices of each ring are kept, ring by ring: each part's exterior, then its holes.
    pub(crate) fn masks(&self) -> impl Iterator<Item = &[bool]> {
        self.rings.iter().map(|r| r.keep.as_slice())
    }

    /// The vertices it has before simplifying.
    pub(crate) fn vertices(&self) -> usize {
        self.rings.iter().map(|r| r.at.len()).sum()
    }
}

/// A coordinate's bits, to find the same place in another ring.
fn key(c: Coord<f64>) -> (u64, u64) {
    // -0.0 and 0.0 are the same place.
    ((c.x + 0.0).to_bits(), (c.y + 0.0).to_bits())
}

/// Keeps every vertex at the same place as a vertex of another ring, of its feature or another:
/// a border or corner they share stays where it is on both sides. The number newly kept in each
/// shape. Holds one entry per distinct place (about 40 bytes).
pub(crate) fn keep_shared(shapes: &mut [Option<Shape>], budget: &mut Budget) -> Result<Vec<usize>, Halt> {
    const SHARED: (usize, usize) = (usize::MAX, usize::MAX);
    let total: usize = shapes.iter().flatten().map(Shape::vertices).sum();
    let mut owners: HashMap<(u64, u64), (usize, usize)> = HashMap::new();
    owners.try_reserve(total).map_err(|_| Halt::Memory)?;
    for (s, shape) in shapes.iter().enumerate() {
        let Some(shape) = shape else { continue };
        for (r, ring) in shape.rings.iter().enumerate() {
            budget.spend(ring.at.len())?;
            for c in &ring.at {
                let owner = owners.entry(key(*c)).or_insert((s, r));
                if *owner != (s, r) {
                    *owner = SHARED;
                }
            }
        }
    }
    let mut kept = vec![0; shapes.len()];
    for (shape, count) in shapes.iter_mut().zip(kept.iter_mut()) {
        let Some(shape) = shape else { continue };
        for ring in &mut shape.rings {
            budget.spend(ring.at.len())?;
            let mut put_back = 0;
            for (k, c) in ring.keep.iter_mut().zip(&ring.at) {
                if !*k && owners.get(&key(*c)) == Some(&SHARED) {
                    *k = true;
                    put_back += 1;
                }
            }
            if put_back > 0 {
                // One pass over the ring, not an insertion each (a long shared border).
                ring.rebuild_kept()?;
                *count += put_back;
            }
        }
    }
    Ok(kept)
}

/// Which side of the line through `a` and `b` `c` is on, exactly (`RobustKernel::orient2d`: J. R.
/// Shewchuk's adaptive precision predicate), where a plain determinant rounds to 0 for large
/// coordinates.
fn orient(a: Coord<f64>, b: Coord<f64>, c: Coord<f64>) -> Orientation {
    RobustKernel::orient2d(a, b, c)
}

/// Whether `c`, on the line through `a` and `b`, is between them.
fn between(a: Coord<f64>, b: Coord<f64>, c: Coord<f64>) -> bool {
    c.x >= a.x.min(b.x) && c.x <= a.x.max(b.x) && c.y >= a.y.min(b.y) && c.y <= a.y.max(b.y)
}

/// Whether segment `pq` crosses `rs`, or `r` or `s` lies on it other than at `p` or `q`. Where `p`
/// or `q` lies on `rs`, it was there before simplifying (they are kept vertices): not counted.
fn meets(p: Coord<f64>, q: Coord<f64>, r: Coord<f64>, s: Coord<f64>) -> bool {
    let (d1, d2, d3, d4) = (orient(r, s, p), orient(r, s, q), orient(p, q, r), orient(p, q, s));
    let opposite = |a: Orientation, b: Orientation| {
        matches!((a, b), (Orientation::Clockwise, Orientation::CounterClockwise) | (Orientation::CounterClockwise, Orientation::Clockwise))
    };
    if opposite(d1, d2) && opposite(d3, d4) {
        return true;
    }
    let on = |d: Orientation, c: Coord<f64>| d == Orientation::Collinear && c != p && c != q && between(p, q, c);
    on(d3, r) || on(d4, s)
}

/// Whether `c` is inside the polygon `poly` (closed back to its first vertex) or on its edge.
fn inside_or_on(poly: &[Coord<f64>], c: Coord<f64>) -> bool {
    let mut inside = false;
    for (i, &p) in poly.iter().enumerate() {
        let q = poly[(i + 1) % poly.len()];
        if orient(p, q, c) == Orientation::Collinear && between(p, q, c) {
            return true;
        }
        if (p.y > c.y) != (q.y > c.y) && c.x < p.x + (c.y - p.y) * (q.x - p.x) / (q.y - p.y) {
            inside = !inside;
        }
    }
    inside
}

/// Whether the simplified segment of `target`'s ring `r` from vertex `a` to vertex `b` crosses a
/// segment of its rings or of `others`' as they are kept, or sweeps over one of their kept vertices
/// (one inside, or on the edge of, the ring's vertices from `a` to `b` closed by the segment).
fn breaks(target: &Shape, r: usize, a: usize, b: usize, others: &[&Shape], budget: &mut Budget) -> Result<bool, Halt> {
    let Some(ring) = target.rings.get(r) else { return Ok(false) };
    let (Some(&p), Some(&q), Some(swept)) = (ring.at.get(a), ring.at.get(b), ring.at.get(a..=b)) else { return Ok(false) };
    let reach = bbox_of(swept);
    budget.spend(swept.len())?;
    for (s, shape) in std::iter::once(target).chain(others.iter().copied()).enumerate() {
        budget.spend(1)?;
        if !touch(shape.bbox, reach) {
            continue;
        }
        for (t, other) in shape.rings.iter().enumerate() {
            budget.spend(1)?;
            if !touch(other.bbox, reach) {
                continue;
            }
            let own = s == 0 && t == r;
            budget.spend(other.kept.len())?;
            let mut last: Option<(usize, Coord<f64>)> = None;
            for &i in &other.kept {
                let Some(&c) = other.at.get(i) else { continue };
                if c != p && c != q && touch(reach, [c.x, c.y, c.x, c.y]) {
                    budget.spend(swept.len())?;
                    if inside_or_on(swept, c) {
                        return Ok(true);
                    }
                }
                if let Some((j, d)) = last
                    && !(own && j == a && i == b)
                    && touch(reach, bbox_of(&[d, c]))
                    && meets(p, q, d, c)
                {
                    return Ok(true);
                }
                last = Some((i, c));
            }
        }
    }
    Ok(false)
}

/// The vertex between `a` and `b` farthest from the segment joining them.
fn farthest(at: &[Coord<f64>], a: usize, b: usize) -> Option<usize> {
    let (p, q) = (*at.get(a)?, *at.get(b)?);
    let (dx, dy) = (q.x - p.x, q.y - p.y);
    let len2 = dx * dx + dy * dy;
    let off = |c: Coord<f64>| {
        let t = if len2 > 0.0 { (((c.x - p.x) * dx + (c.y - p.y) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
        (c.x - (p.x + t * dx)).hypot(c.y - (p.y + t * dy))
    };
    (a + 1..b).filter_map(|k| at.get(k).map(|c| (k, off(*c)))).max_by(|x, y| x.1.total_cmp(&y.1)).map(|(k, _)| k)
}

/// Puts back vertices of `target` until none of its simplified segments crosses a segment of its
/// rings or of `others`' as they are kept, or sweeps over one of their kept vertices. The number put
/// back.
pub(crate) fn keep_apart(target: &mut Shape, others: &[&Shape], budget: &mut Budget) -> Result<usize, Halt> {
    let mut added = 0;
    loop {
        let mut changed = false;
        for r in 0..target.rings.len() {
            let kept = target.rings.get(r).map(|ring| ring.kept.clone()).unwrap_or_default();
            for w in kept.windows(2) {
                let (a, b) = (w[0], w[1]);
                if b <= a + 1 || !breaks(target, r, a, b, others, budget)? {
                    continue;
                }
                let Some(ring) = target.rings.get_mut(r) else { continue };
                if let Some(k) = farthest(&ring.at, a, b) {
                    ring.put_back(k);
                    added += 1;
                    changed = true;
                }
            }
        }
        if !changed {
            return Ok(added);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use geo::{LineString, Polygon};

    fn c(x: f64, y: f64) -> Coord<f64> {
        Coord { x, y }
    }

    fn polygon(rings: &[&[(f64, f64)]]) -> MultiPolygon<f64> {
        let ring = |r: &[(f64, f64)]| LineString::new(r.iter().map(|&(x, y)| c(x, y)).collect());
        MultiPolygon::new(vec![Polygon::new(ring(rings[0]), rings[1..].iter().map(|r| ring(r)).collect())])
    }

    fn kept(s: &Shape) -> Vec<Vec<bool>> {
        s.masks().map(<[bool]>::to_vec).collect()
    }

    /// Segments meet where they cross or one's end lies on the other, not where they only share an
    /// end, nor where the simplified segment's own end lies on the other.
    #[test]
    fn segments_meet_where_they_cross_or_touch() {
        assert!(meets(c(0.0, 0.0), c(2.0, 2.0), c(0.0, 2.0), c(2.0, 0.0)));
        assert!(meets(c(0.0, 0.0), c(2.0, 0.0), c(1.0, 0.0), c(1.0, 1.0)));
        assert!(meets(c(0.0, 0.0), c(2.0, 0.0), c(-1.0, 0.0), c(1.0, 0.0)));
        assert!(!meets(c(0.0, 0.0), c(2.0, 0.0), c(2.0, 0.0), c(3.0, 1.0)));
        assert!(!meets(c(0.0, 0.0), c(2.0, 0.0), c(0.0, 1.0), c(2.0, 1.0)));
        assert!(!meets(c(1.0, 0.0), c(1.0, 2.0), c(0.0, 0.0), c(2.0, 0.0)));
        assert!(inside_or_on(&[c(0.0, 0.0), c(2.0, 0.0), c(2.0, 2.0)], c(1.5, 0.5)));
        assert!(inside_or_on(&[c(0.0, 0.0), c(2.0, 0.0), c(2.0, 2.0)], c(1.0, 0.0)));
        assert!(!inside_or_on(&[c(0.0, 0.0), c(2.0, 0.0), c(2.0, 2.0)], c(0.5, 1.5)));
    }

    /// #4522's notch: a square whose notch vertex Douglas–Peucker took away, and a triangle in the
    /// notch. The square's simplified top sweeps over the triangle: the notch vertex is put back,
    /// and nothing else is; alone it isn't, and out of work it says so.
    #[test]
    fn a_segment_sweeping_over_a_neighbour_gets_its_vertex_back() {
        let square = polygon(&[&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (5.0, 6.0), (0.0, 10.0), (0.0, 0.0)]]);
        let flat = polygon(&[&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0), (0.0, 0.0)]]);
        let triangle = polygon(&[&[(4.0, 7.5), (6.0, 7.5), (5.0, 9.5), (4.0, 7.5)]]);
        let simplified = || Shape::new(&square, &flat).unwrap().unwrap();
        let b = Shape::whole(&triangle).unwrap();
        let mut a = simplified();
        assert_eq!(keep_apart(&mut a, &[&b], &mut Budget::new(1_000)), Ok(1));
        assert_eq!(kept(&a), [vec![true; 6]]);
        let mut alone = simplified();
        assert_eq!(keep_apart(&mut alone, &[], &mut Budget::new(1_000)), Ok(0));
        assert_eq!(kept(&alone), [vec![true, true, true, false, true, true]]);
        assert_eq!(keep_apart(&mut simplified(), &[&b], &mut Budget::new(3)), Err(Halt::Work));
        // Both as parts of one feature: the same.
        let both = MultiPolygon::new(vec![square.0[0].clone(), triangle.0[0].clone()]);
        let mut one = Shape::new(&both, &MultiPolygon::new(vec![flat.0[0].clone(), triangle.0[0].clone()])).unwrap().unwrap();
        assert_eq!(keep_apart(&mut one, &[], &mut Budget::new(1_000)), Ok(1));
        assert_eq!(kept(&one), [vec![true; 6], vec![true; 4]]);
    }

    /// A peak whose top vertex Douglas–Peucker took away, with a hole in the peak: the simplified
    /// edge would sweep over the hole, so the top vertex is put back.
    #[test]
    fn a_segment_sweeping_over_a_hole_gets_its_vertex_back() {
        let peak = polygon(&[
            &[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (5.0, 14.0), (0.0, 10.0), (0.0, 0.0)],
            &[(4.0, 10.5), (5.0, 12.5), (6.0, 10.5), (4.0, 10.5)],
        ]);
        let flat = polygon(&[
            &[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0), (0.0, 0.0)],
            &[(4.0, 10.5), (5.0, 12.5), (6.0, 10.5), (4.0, 10.5)],
        ]);
        let mut a = Shape::new(&peak, &flat).unwrap().unwrap();
        assert_eq!(keep_apart(&mut a, &[], &mut Budget::new(1_000)), Ok(1));
        assert_eq!(kept(&a), [vec![true; 6], vec![true; 4]]);
        assert_eq!(a.kept_plane(), peak);
    }

    /// A square whose bottom runs along a neighbour's edge, its corners on that edge where the
    /// neighbour has no vertex (a T junction): its simplified bottom is no crossing.
    /// A closing vertex after one a hair from it is matched to itself, not to that one (CodeRabbit
    /// on #4987): the ring stays closed.
    #[test]
    fn the_exact_vertex_is_matched_where_one_a_hair_away_comes_first() {
        let ring = |c: &[(f64, f64)]| MultiPolygon::new(vec![Polygon::new(LineString::from(c.to_vec()), vec![])]);
        let before = ring(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0), (0.0, 1e-7), (0.0, 0.0)]);
        let after = ring(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0), (0.0, 0.0)]);
        let shape = Shape::new(&before, &after).unwrap().unwrap();
        assert_eq!(shape.masks().next().unwrap(), &[true, true, true, true, false, true]);
    }

    /// Segments whose plain determinants round to 0 at large coordinates still cross (CodeRabbit on
    /// #4987).
    #[test]
    fn segments_crossing_at_large_coordinates_meet() {
        let c = |x: f64, y: f64| Coord { x, y };
        assert!(meets(
            c(0.0, 0.0),
            c(1_000_000_000.0, 999_999_999.0),
            c(-999_999_999.0, -999_999_998.0),
            c(1_999_999_999.0, 1_999_999_997.0)
        ));
    }

    #[test]
    fn a_kept_vertex_on_a_neighbours_edge_is_no_crossing() {
        let square = polygon(&[&[(0.0, 0.0), (2.5, 0.2), (5.0, 0.0), (5.0, 5.0), (0.0, 5.0), (0.0, 0.0)]]);
        let flat = polygon(&[&[(0.0, 0.0), (5.0, 0.0), (5.0, 5.0), (0.0, 5.0), (0.0, 0.0)]]);
        let below = polygon(&[&[(-5.0, 0.0), (10.0, 0.0), (10.0, -5.0), (-5.0, -5.0), (-5.0, 0.0)]]);
        let mut a = Shape::new(&square, &flat).unwrap().unwrap();
        assert_eq!(keep_apart(&mut a, &[&Shape::whole(&below).unwrap()], &mut Budget::new(1_000)), Ok(0));
    }

    /// A place two rings share is kept on both; `after` that isn't `before` with vertices taken
    /// away is `None`.
    #[test]
    fn shared_places_are_kept_and_shapes_match_their_vertices() {
        let left = polygon(&[&[(0.0, 0.0), (5.0, 0.0), (5.2, 5.0), (5.0, 10.0), (0.0, 10.0), (0.0, 0.0)]]);
        let left_flat = polygon(&[&[(0.0, 0.0), (5.0, 0.0), (5.0, 10.0), (0.0, 10.0), (0.0, 0.0)]]);
        let right = polygon(&[&[(5.0, 0.0), (10.0, 0.0), (10.0, 10.0), (5.0, 10.0), (5.2, 5.0), (5.0, 0.0)]]);
        let mut shapes = vec![Shape::new(&left, &left_flat).unwrap(), Some(Shape::whole(&right).unwrap()), None];
        assert_eq!(keep_shared(&mut shapes, &mut Budget::new(1_000)), Ok(vec![1, 0, 0]));
        assert_eq!(kept(shapes[0].as_ref().unwrap()), [vec![true; 6]]);
        assert_eq!(shapes[0].as_ref().unwrap().vertices(), 6);
        let moved = polygon(&[&[(0.0, 0.0), (5.0, 0.0), (6.0, 6.0), (0.0, 10.0), (0.0, 0.0)]]);
        assert!(Shape::new(&left, &moved).unwrap().is_none());
        assert!(Shape::new(&left, &MultiPolygon::new(vec![left.0[0].clone(), left.0[0].clone()])).unwrap().is_none());
    }
}
